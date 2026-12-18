use anyhow::{Context, Result, ensure};
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub instance_id: Uuid,
    pub public_host: String,
    pub bootstrap_listen: SocketAddr,
    pub platform_listen: SocketAddr,
    pub notify_listen: SocketAddr,
    /// Omit to accept both native revisions, or pin a single client build.
    #[serde(default)]
    pub client_build: Option<halcyon_ce_platform::ClientBuild>,
    #[serde(default)]
    pub native_state_updates: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ping_sites: Vec<halcyon_ce_platform::PingSite>,
    pub xmpp_listen: Option<SocketAddr>,
    pub game_bind: IpAddr,
    pub game_port_range: Option<halcyon_game::PortRange>,
    #[serde(default)]
    pub admission: halcyon_game::AdmissionPolicy,
    #[serde(default)]
    pub free_aral_reroll: bool,
    #[serde(default)]
    pub unlock_all_talents: bool,
    pub max_rooms: usize,
    pub seats_per_match: usize,
    pub database: PathBuf,
    pub jwt_secret: PathBuf,
    pub certificate: PathBuf,
    pub private_key: PathBuf,
    pub replay_dir: Option<PathBuf>,
    pub manifests_dir: Option<PathBuf>,
    pub content_file: Option<PathBuf>,
    pub provider: Option<halcyon_ce_platform::ProviderConfig>,
    pub admin: Option<Admin>,
    pub federation: Option<Peers>,
    #[serde(default)]
    pub rate_limit: halcyon_platform::RateLimitConfig,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Peers {
    /// JSON configuration for the node identities, mTLS and Raft database.
    pub cluster_file: PathBuf,
    pub journal: PathBuf,
    #[serde(default)]
    pub latency_ms: std::collections::BTreeMap<Uuid, u32>,
    pub max_latency_ms: u32,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Admin {
    pub origin: String,
    pub username: String,
    pub password_hash: String,
}

fn create(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?
        .write_all(bytes)?;
    Ok(())
}

impl Config {
    pub fn init(dir: &Path, host: String) -> Result<()> {
        ensure!(
            host.parse::<axum::http::uri::Authority>().is_ok() && !host.contains(['/', ':', '@']),
            "expected DNS name or IPv4 address"
        );
        fs::create_dir_all(dir)?;
        let dir = dir.canonicalize()?;
        ensure!(
            fs::read_dir(&dir)?.next().is_none(),
            "initialization needs an empty directory"
        );
        let bound = IpAddr::from([0, 0, 0, 0]);
        let password = Uuid::new_v4().simple().to_string();
        let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes())
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| anyhow::anyhow!(e.to_string()))?
            .to_string();
        let config = Self {
            free_aral_reroll: false,
            // New CE guests use the observed rare/epic/legendary levels.
            // Existing configurations without the key retain local progression.
            unlock_all_talents: true,
            instance_id: Uuid::new_v4(),
            public_host: host.clone(),
            bootstrap_listen: SocketAddr::new(bound, 8080),
            platform_listen: SocketAddr::new(bound, 8443),
            notify_listen: SocketAddr::new(bound, 2112),
            client_build: Default::default(),
            native_state_updates: false,
            ping_sites: vec![],
            xmpp_listen: Some(SocketAddr::new(bound, 5222)),
            game_bind: bound,
            game_port_range: None,
            admission: Default::default(),
            max_rooms: 8,
            seats_per_match: 10,
            database: "platform.sqlite".into(),
            jwt_secret: "jwt.key".into(),
            certificate: "tls.pem".into(),
            private_key: "tls.key".into(),
            replay_dir: None,
            manifests_dir: None,
            content_file: None,
            provider: None,
            federation: None,
            rate_limit: Default::default(),
            admin: Some(Admin {
                origin: format!("https://{host}:8443"),
                username: "admin".into(),
                password_hash: hash,
            }),
        };
        let cert = rcgen::generate_simple_self_signed(vec![host, "localhost".into()])?;
        create(
            &dir.join(&config.private_key),
            cert.key_pair.serialize_pem().as_bytes(),
        )?;
        create(&dir.join(&config.certificate), cert.cert.pem().as_bytes())?;
        let secret = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
        create(&dir.join(&config.jwt_secret), &secret)?;
        create(&dir.join("initial-admin-password"), password.as_bytes())?;
        create(
            &dir.join("server.toml"),
            toml::to_string_pretty(&config)?.as_bytes(),
        )
    }
    pub fn read(path: &Path) -> Result<Self> {
        let mut c: Self = toml::from_str(
            &fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?,
        )?;
        let base = path.parent().context("missing configuration directory")?;
        for dest in [
            &mut c.database,
            &mut c.jwt_secret,
            &mut c.certificate,
            &mut c.private_key,
        ]
        .into_iter()
        .chain(c.replay_dir.iter_mut())
        .chain(c.manifests_dir.iter_mut())
        .chain(c.content_file.iter_mut())
        {
            if dest.is_relative() {
                *dest = base.join(&*dest);
            }
        }
        ensure!(
            c.max_rooms > 0 && (1..=10).contains(&c.seats_per_match),
            "invalid game capacity"
        );
        if let Some(peers) = &mut c.federation {
            peers.cluster_file = base.join(&peers.cluster_file);
            peers.journal = base.join(&peers.journal);
        }
        if let Some(provider) = &mut c.provider {
            provider.public_key_pem = base.join(&provider.public_key_pem);
        }
        c.rate_limit
            .validate()
            .map_err(|reason| anyhow::anyhow!("invalid rate_limit configuration: {reason}"))?;
        Ok(c)
    }
}

#[cfg(test)]
mod latency_config_tests {
    use super::{Config, Peers};

    #[test]
    fn client_build_defaults_to_both_and_accepts_only_known_pins() {
        use halcyon_ce_platform::ClientBuild;

        let dir = tempfile::tempdir().unwrap();
        Config::init(dir.path(), "localhost".into()).unwrap();
        let path = dir.path().join("server.toml");
        let mut settings = std::fs::read_to_string(&path)
            .unwrap()
            .parse::<toml::Table>()
            .unwrap();
        assert!(Config::read(&path).unwrap().unlock_all_talents);
        settings.remove("unlock_all_talents");
        std::fs::write(&path, toml::to_string(&settings).unwrap()).unwrap();
        assert!(!Config::read(&path).unwrap().unlock_all_talents);
        assert!(!settings.contains_key("client_build"));
        assert_eq!(Config::read(&path).unwrap().client_build, None);
        for (name, build) in [
            ("android-147219", ClientBuild::Android147219),
            ("windows-102405", ClientBuild::Windows102405),
        ] {
            settings.insert("client_build".into(), name.into());
            std::fs::write(&path, toml::to_string(&settings).unwrap()).unwrap();
            assert_eq!(Config::read(&path).unwrap().client_build, Some(build));
        }
        settings.insert("client_build".into(), "windows-147219".into());
        std::fs::write(&path, toml::to_string(&settings).unwrap()).unwrap();
        assert!(Config::read(&path).is_err());
    }

    #[test]
    fn omitted_and_empty_rtt_maps_deserialize_to_auto_mode() {
        let base = "cluster_file = 'pool.json'\njournal = 'host.sqlite'\nmax_latency_ms = 90\n";
        let omitted: Peers = toml::from_str(base).unwrap();
        assert!(omitted.latency_ms.is_empty());
        let empty: Peers = toml::from_str(&format!("{base}[latency_ms]\n")).unwrap();
        assert!(empty.latency_ms.is_empty());
        let explicit: Peers = toml::from_str(&format!(
            "{base}[latency_ms]\n'00000000-0000-0000-0000-000000000001' = 27\n"
        ))
        .unwrap();
        assert_eq!(explicit.latency_ms[&uuid::Uuid::from_u128(1)], 27);
    }

    #[test]
    fn server_toml_rate_limit_is_backwards_compatible_and_validates_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        let base = r#"
instance_id = "00000000-0000-0000-0000-000000000001"
public_host = "127.0.0.1"
bootstrap_listen = "127.0.0.1:8080"
platform_listen = "127.0.0.1:8443"
notify_listen = "127.0.0.1:2112"
game_bind = "127.0.0.1"
max_rooms = 2
seats_per_match = 2
database = "platform.sqlite"
jwt_secret = "jwt.key"
certificate = "tls.pem"
private_key = "tls.key"
"#;
        // 1. Existing server.toml without [rate_limit] loads generous defaults.
        std::fs::write(&path, base).unwrap();
        let legacy = Config::read(&path).unwrap();
        assert_eq!(
            legacy.rate_limit,
            halcyon_platform::RateLimitConfig::default()
        );
        assert!(legacy.rate_limit.enabled);

        // 2. Partial [rate_limit] section accepts integer rates and preserves omitted defaults.
        std::fs::write(
            &path,
            format!("{base}\n[rate_limit]\nrequests_per_second = 40\nburst = 80\n"),
        )
        .unwrap();
        let partial = Config::read(&path).unwrap();
        assert_eq!(partial.rate_limit.requests_per_second, 40.0);
        assert_eq!(partial.rate_limit.burst, 80);
        assert_eq!(
            partial.rate_limit.ws_burst,
            halcyon_platform::RateLimitConfig::default().ws_burst
        );

        // 3. Explicit full [rate_limit] with floats and disabled flag parses cleanly.
        std::fs::write(
            &path,
            format!(
                "{base}\n[rate_limit]\nenabled = false\nrequests_per_second = 12.5\nburst = 20\nws_handshakes_per_second = 3.5\nws_burst = 5\nmax_buckets = 512\nbucket_ttl_secs = 90\ntrust_proxy_headers = true\n"
            ),
        )
        .unwrap();
        let custom = Config::read(&path).unwrap();
        assert!(!custom.rate_limit.enabled);
        assert_eq!(custom.rate_limit.requests_per_second, 12.5);
        assert_eq!(custom.rate_limit.ws_handshakes_per_second, 3.5);
        assert_eq!(custom.rate_limit.max_buckets, 512);
        assert!(custom.rate_limit.trust_proxy_headers);

        // 4. Invalid [rate_limit] values (zero burst, unknown field) are rejected cleanly.
        std::fs::write(&path, format!("{base}\n[rate_limit]\nburst = 0\n")).unwrap();
        assert!(Config::read(&path).is_err());
        std::fs::write(&path, format!("{base}\n[rate_limit]\nunknown_key = 1\n")).unwrap();
        assert!(Config::read(&path).is_err());

        // 5. Config::init writes a round-trippable server.toml.
        let init_dir = dir.path().join("init");
        Config::init(&init_dir, "localhost".into()).unwrap();
        let initialized = Config::read(&init_dir.join("server.toml")).unwrap();
        assert_eq!(
            initialized.rate_limit,
            halcyon_platform::RateLimitConfig::default()
        );
    }
}
