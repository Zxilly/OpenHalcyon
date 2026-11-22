use halcyon_data::{GameData, RULES_VERSION};
use halcyon_protocol::wire_opcode;
use std::{fs, process::Command};

#[test]
fn exported_catalog_and_builtin_check_data_report_embedded_catalog() {
    let root = tempfile::tempdir().unwrap();
    let catalog_record = |name: &str| {
        let field = format!(
            "{:0<76}",
            name.as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        serde_json::to_string(&CatalogPacket {
            dir: Direction::Server,
            opcode: wire_opcode::DraftCatalogEntry,
            payload: &field,
        })
        .unwrap()
    };
    let trace = root.path().join("match_decoded.jsonl");
    fs::write(
        &trace,
        [
            serde_json::to_string(&CatalogPacket {
                dir: Direction::Client,
                opcode: wire_opcode::DraftCatalogEntry,
                payload: "private",
            })
            .unwrap(),
            catalog_record("*Hero*"),
            serde_json::to_string(&HandlePacket {
                dir: Direction::Server,
                opcode: wire_opcode::PlayerLoadedScene,
                handle: "private",
            })
            .unwrap(),
            catalog_record("Hero_Skin_Snow"),
        ]
        .join("\n"),
    )
    .unwrap();
    let export = Command::new(env!("CARGO_BIN_EXE_openhalcyon"))
        .arg("export-catalog")
        .arg("--trace")
        .arg(&trace)
        .output()
        .unwrap();
    assert!(
        export.status.success(),
        "{}",
        String::from_utf8_lossy(&export.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(&export.stdout).unwrap(),
        ["*Hero*", "Hero_Skin_Snow"]
    );

    let builtin = GameData::builtin();
    assert_eq!(builtin.hero_names.len(), 57);
    assert_eq!(builtin.skin_names.len(), 218);
    assert!(builtin.hero_names.iter().any(|h| h == "Ringo"));

    let check = Command::new(env!("CARGO_BIN_EXE_openhalcyon"))
        .arg("check-data")
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["rulesVersion"], RULES_VERSION);
    assert_eq!(report["rulesDigest"], RULES_VERSION);
    assert_eq!(report["contentDigest"], RULES_VERSION);
    assert_eq!(report["draftHeroes"], 57);
    assert_eq!(report["draftSkins"], 218);
    assert_eq!(report["supplemental"]["referenceDigest"], RULES_VERSION);
    assert_eq!(report["supplemental"]["meshes"], 16);
    assert_eq!(report["supplemental"]["tiles"], 8059);
}

#[derive(serde::Serialize)]
struct HandlePacket<'a> {
    dir: Direction,
    opcode: u16,
    handle: &'a str,
}

#[derive(serde::Serialize)]
struct CatalogPacket<'a> {
    dir: Direction,
    opcode: u16,
    payload: &'a str,
}

#[derive(serde::Serialize)]
enum Direction {
    #[serde(rename = "S2C")]
    Server,
    #[serde(rename = "C2S")]
    Client,
}
