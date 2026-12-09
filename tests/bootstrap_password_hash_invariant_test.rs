// SPDX-License-Identifier: BUSL-1.1

//! Default test harness bootstrap hash must be stable across builders so
//! HA replicas share one SQLCipher key (see `TEST_BOOTSTRAP_PASSWORD_HASH`
//! in `common/mod.rs`).

use crate::common;

use common::TestServer;

fn extract_bootstrap_hash_line(cfg: &str) -> String {
    let doc: serde_yaml::Value = serde_yaml::from_str(cfg).unwrap();
    doc["advanced"]["bootstrap_password_hash"]
        .as_str()
        .unwrap_or_else(|| panic!("bootstrap_password_hash not found in config:\n{cfg}"))
        .to_string()
}

#[test]
fn default_bootstrap_hash_matches_across_builders() {
    let a = TestServer::builder().generated_config_document();
    let b = TestServer::builder().generated_config_document();

    let h_a = extract_bootstrap_hash_line(&a);
    let h_b = extract_bootstrap_hash_line(&b);

    assert_eq!(h_a, h_b, "two default builders must agree");
    assert_eq!(
        h_a,
        common::TEST_BOOTSTRAP_PASSWORD_HASH,
        "default builders must embed the shared constant hash"
    );
}
