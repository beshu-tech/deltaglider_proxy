// SPDX-License-Identifier: BUSL-1.1

//! A bucket change that answered 2xx shows in every later listing, also when
//! a config apply swapped the engine between the change and the listing.

use crate::api::handlers::AppState;
use crate::config::Config;
use crate::deltaglider::DynEngine;
use crate::storage::StorageBackend as _;

async fn rebuilt() -> (
    std::sync::Arc<AppState>,
    std::sync::Arc<DynEngine>,
    impl Sized,
) {
    let dir = crate::storage::data_dir();
    let cfg = Config::from_yaml_str(&format!(
        "storage:\n  filesystem: {}\n",
        dir.path().display()
    ))
    .unwrap();
    let app = AppState::for_tests(DynEngine::new(&cfg, None).await.unwrap());
    // The request took its engine before the apply; the apply swaps it.
    let old = app.engine.load_full();
    let new = crate::config_apply::build_engine(&app, &cfg).await.unwrap();
    crate::config_apply::install_engine(&app, new, "test apply");
    (app, old, dir)
}

#[tokio::test]
async fn a_bucket_created_on_the_old_engine_is_listed_by_the_new_one() {
    let (app, old, _dir) = rebuilt().await;
    let new = app.engine.load_full();
    // A listing on the new engine arms its freshness window before the create.
    assert!(new.list_buckets().await.unwrap().is_empty());
    old.create_bucket("raced").await.unwrap();
    assert_eq!(new.list_buckets().await.unwrap(), vec!["raced".to_string()]);
    let origins = new.list_bucket_origins().await.unwrap();
    assert!(origins.iter().any(|b| b.name == "raced"));
}

#[tokio::test]
async fn a_bucket_deleted_on_the_old_engine_is_gone_from_the_new_one() {
    let (app, old, _dir) = rebuilt().await;
    let new = app.engine.load_full();
    new.create_bucket("doomed").await.unwrap();
    assert_eq!(
        new.list_buckets().await.unwrap(),
        vec!["doomed".to_string()]
    );
    old.storage().delete_bucket("doomed").await.unwrap();
    assert!(new.list_buckets().await.unwrap().is_empty());
}
