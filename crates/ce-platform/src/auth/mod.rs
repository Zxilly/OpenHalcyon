pub(crate) mod profile;
pub(crate) mod provider;

pub use provider::{ProviderConfig, ProviderProduct};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ClientBuild, Error, now};

pub use halcyon_types::player_tag::{
    PLAYER_TAG_HEX_LEN, TRUNCATED_JWT_WINDOW_BYTES, extract_truncated_jwt_tag,
    player_truncation_tag,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Scope {
    Guest,
    Session,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Claims {
    /// Leading compact player discriminator (`{"d":"<12hex>"`, 19 payload bytes)
    /// that survives unmodified CE 4.13.4's 63-byte `c2s 1000` truncation window.
    #[serde(default)]
    pub d: String,
    pub player_id: Uuid,
    #[serde(rename = "playerUuid")]
    pub player_uuid: Uuid,
    pub scope: Scope,
    // Older guest and session tokens predate per-session build negotiation.
    #[serde(default)]
    pub build: Option<ClientBuild>,
    pub credential: String,
    session_id: Uuid,
    game_id: String,
    region: String,
    time: u64,
    exp: u64,
    #[serde(rename = "_entropy")]
    nonce: Uuid,
}

pub(crate) struct Tokens {
    signer: EncodingKey,
    verifier: DecodingKey,
}

impl Tokens {
    pub fn new(secret: &[u8]) -> Result<Self, Error> {
        if secret.len() < 32 {
            return Err(Error::Config("JWT key requires at least 32 bytes"));
        }
        Ok(Self {
            signer: EncodingKey::from_secret(secret),
            verifier: DecodingKey::from_secret(secret),
        })
    }

    pub fn sign(
        &self,
        id: Uuid,
        credential: &str,
        scope: Scope,
        build: ClientBuild,
    ) -> Result<String, Error> {
        let time = now();
        let ttl = match scope {
            Scope::Guest => 10 * 365 * 86400,
            Scope::Session => 86400,
        };
        let claims = Claims {
            d: player_truncation_tag(id),
            player_id: id,
            player_uuid: id,
            scope,
            build: Some(build),
            credential: credential.to_owned(),
            session_id: Uuid::new_v4(),
            game_id: "kindred".into(),
            region: "na".into(),
            time,
            exp: time + ttl,
            nonce: Uuid::new_v4(),
        };
        self.encode(&claims)
    }

    fn encode(&self, claims: &Claims) -> Result<String, Error> {
        encode(&Header::new(Algorithm::HS256), claims, &self.signer).map_err(|_| Error::Internal)
    }

    /// Carry a recovered guest to the new client without extending its lifetime.
    pub fn rebind_guest(&self, mut claims: Claims, build: ClientBuild) -> Result<String, Error> {
        if claims.scope != Scope::Guest {
            return Err(Error::Unauthorized);
        }
        claims.build = Some(build);
        claims.d = player_truncation_tag(claims.player_id);
        self.encode(&claims)
    }

    pub fn verify(&self, raw: &str, scope: Scope) -> Result<Claims, Error> {
        let claims = decode::<Claims>(raw, &self.verifier, &Validation::new(Algorithm::HS256))
            .map_err(|_| Error::Unauthorized)?
            .claims;
        if claims.scope != scope
            || claims.game_id != "kindred"
            || claims.player_uuid != claims.player_id
            || (!claims.d.is_empty() && claims.d != player_truncation_tag(claims.player_id))
        {
            return Err(Error::Unauthorized);
        }
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_tokens_keep_player_discriminator_intact_within_63_bytes() {
        let tokens = Tokens::new(&[0x42; 32]).unwrap();
        // Sequential low-diff UUIDs would collide in the leading bytes without hashing.
        let player_a = Uuid::from_u128(1);
        let player_b = Uuid::from_u128(2);

        for scope in [Scope::Guest, Scope::Session] {
            let tok_a1 = tokens
                .sign(player_a, "cred-a1", scope, ClientBuild::default())
                .unwrap();
            let tok_a2 = tokens
                .sign(player_a, "cred-a2", scope, ClientBuild::default())
                .unwrap();
            let tok_b = tokens
                .sign(player_b, "cred-b", scope, ClientBuild::default())
                .unwrap();

            assert!(tok_a1.len() > TRUNCATED_JWT_WINDOW_BYTES);
            let prefix_a1 = &tok_a1[..TRUNCATED_JWT_WINDOW_BYTES];
            let prefix_a2 = &tok_a2[..TRUNCATED_JWT_WINDOW_BYTES];
            let prefix_b = &tok_b[..TRUNCATED_JWT_WINDOW_BYTES];

            // Same player keeps an identical 63-byte prefix across token rotations.
            assert_eq!(prefix_a1, prefix_a2);
            // Different players remain distinguishable within the 63-byte truncation window.
            assert_ne!(prefix_a1, prefix_b);

            let expected_a = player_truncation_tag(player_a);
            let expected_b = player_truncation_tag(player_b);
            assert_eq!(expected_a.len(), PLAYER_TAG_HEX_LEN);
            assert_ne!(expected_a, expected_b);

            assert_eq!(
                extract_truncated_jwt_tag(prefix_a1),
                Some(expected_a.clone())
            );
            assert_eq!(extract_truncated_jwt_tag(&tok_a1), Some(expected_a));
            assert_eq!(extract_truncated_jwt_tag(prefix_b), Some(expected_b));

            // Decoded 26-char payload prefix must hold the full `{"d":"<12hex>"` literal.
            let payload_prefix = prefix_a1.split('.').nth(1).unwrap();
            assert_eq!(payload_prefix.len(), 26);
            #[derive(Serialize)]
            struct LeadingClaim {
                d: String,
                tail: bool,
            }
            let expected_token = encode(
                &Header::default(),
                &LeadingClaim {
                    d: player_truncation_tag(player_a),
                    tail: false,
                },
                &EncodingKey::from_secret(b"prefix fixture"),
            )
            .unwrap();
            assert_eq!(prefix_a1, &expected_token[..TRUNCATED_JWT_WINDOW_BYTES]);

            // Full tokens still verify cleanly and truncated prefixes are rejected over RPC.
            assert_eq!(tokens.verify(&tok_a1, scope).unwrap().player_id, player_a);
            assert!(matches!(
                tokens.verify(prefix_a1, scope),
                Err(Error::Unauthorized)
            ));
        }
    }

    #[test]
    fn verify_accepts_legacy_tokens_without_d_and_rejects_mismatched_d() {
        #[derive(Serialize)]
        struct LegacyClaims {
            player_id: Uuid,
            #[serde(rename = "playerUuid")]
            player_uuid: Uuid,
            scope: Scope,
            credential: String,
            session_id: Uuid,
            game_id: String,
            region: String,
            time: u64,
            exp: u64,
            #[serde(rename = "_entropy")]
            nonce: Uuid,
        }

        let secret = [0x24; 32];
        let tokens = Tokens::new(&secret).unwrap();
        let signer = EncodingKey::from_secret(&secret);
        let id = Uuid::new_v4();
        let t = now();

        let legacy = encode(
            &Header::new(Algorithm::HS256),
            &LegacyClaims {
                player_id: id,
                player_uuid: id,
                scope: Scope::Guest,
                credential: "legacy-cred".into(),
                session_id: Uuid::new_v4(),
                game_id: "kindred".into(),
                region: "na".into(),
                time: t,
                exp: t + 3600,
                nonce: Uuid::new_v4(),
            },
            &signer,
        )
        .unwrap();
        let verified = tokens.verify(&legacy, Scope::Guest).unwrap();
        assert_eq!(verified.player_id, id);
        assert!(verified.d.is_empty());
        assert_eq!(verified.build, None);
        let rebound = tokens
            .rebind_guest(verified, ClientBuild::Windows102405)
            .unwrap();
        let updated = tokens.verify(&rebound, Scope::Guest).unwrap();
        assert_eq!(updated.build, Some(ClientBuild::Windows102405));
        assert_eq!(updated.exp, t + 3600);
        assert_eq!(updated.player_id, id);
        assert_eq!(updated.d, player_truncation_tag(id));

        let tampered = encode(
            &Header::new(Algorithm::HS256),
            &Claims {
                d: "000000000000".into(),
                player_id: id,
                player_uuid: id,
                scope: Scope::Session,
                build: Some(ClientBuild::default()),
                credential: "cred".into(),
                session_id: Uuid::new_v4(),
                game_id: "kindred".into(),
                region: "na".into(),
                time: t,
                exp: t + 3600,
                nonce: Uuid::new_v4(),
            },
            &signer,
        )
        .unwrap();
        assert!(matches!(
            tokens.verify(&tampered, Scope::Session),
            Err(Error::Unauthorized)
        ));
    }

    #[test]
    fn extract_truncated_jwt_tag_rejects_invalid_inputs() {
        assert_eq!(extract_truncated_jwt_tag(""), None);
        assert_eq!(extract_truncated_jwt_tag("no-dots"), None);
        assert_eq!(
            extract_truncated_jwt_tag(".eyJkIjoiMDEyMzQ1Njc4OWFiIn0"),
            None
        );
        assert_eq!(extract_truncated_jwt_tag("hdr.!!!"), None);
        assert_eq!(
            extract_truncated_jwt_tag(
                "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJwbGF5ZXJfaWQiOiIxIn0"
            ),
            None
        );
        // Uppercase or short hex is rejected.
        let bad_hex = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJkIjoiMDEyMzQ1Njc4OUFCIn0";
        assert_eq!(extract_truncated_jwt_tag(bad_hex), None);
    }
}
