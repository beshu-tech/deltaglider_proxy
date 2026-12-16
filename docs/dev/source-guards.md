# Source guards

A source guard is a lib test that reads `src/` (text through `source_scan`, syntax trees through `source_scan::ast`) and fails when a rule is broken. A text guard has one weakness: when a rename moves the name it looks for, it finds nothing and passes. This page lists every guard that matches source text, whether a type can carry the rule, and what makes the guard fail when its subject is gone.

## The shared check

`source_scan::subject` holds the check.

- `require_defined(guard, names)` fails when a name does not resolve to an item that `src/` defines (a function, method, type, trait, constant, static, module, variant or macro). A field is no item: write it as `Struct::field`. A local variable is no item either, except a local closure that a guard calls by name. A name of std or of a dependency is listed in `EXTERNAL` with a reason.
- A name that several items carry (`store`, `delete`, `record`, `Client`, `get_object`) is refused as a bare name: a rename of one item would leave the others and the guard green. Write it as `Type::method`, `Trait::method`, `Enum::Variant` or `module::function`. The same impl, trait, enum, struct or module must define it.
- `require_text(guard, file, text, needles)` does the same for text that is not code (a workflow, a doc, a TypeScript file).
- `Facts::calls_named` (the syntax-tree guards) runs `require_exists` on the real tree: a call name is a method name, so any item of that name is enough. Every guard that looks up a call by name has the check without an edit.

`source_scan::prod_head(text)` is the production head of a file: the text before its first `#[cfg(test)] mod`. A guard never cuts a file at the first `#[cfg(test)]` text, because that attribute can sit on a test-only item inside production code. `guards_read_production_text_through_prod_head` refuses the raw cut. The guard `store_commits_record_the_counter_before_the_next_await` scanned only the first 78 lines of `store.rs` for this reason.

A new guard that bans or counts a name starts with `require_defined`. Its failure text tells the author to update the name.

## Fix column

| Code | Meaning |
|---|---|
| C | Converted. A type or module privacy carries the rule. The compiler enforces it, so the guard checks less or nothing. |
| S | `require_defined` runs first. A rename turns the guard red. |
| N | The guard already fails when its subject is gone: it scans a list that must not be empty (`the scan found …`), or it checks both directions. No change. |
| T | The subject is text that is not Rust (YAML, TypeScript, Markdown, a golden file). The guard reads a fixed file, so a missing file or text panics. |
| R | A ban on a removed or foreign name. The rule is the absence of the name, so a rename cannot hide it. |
| K | Not changed. The file is on the skip list of this work (`spool.rs`, `multipart.rs`, `storage/encrypting`, `s3_router.rs`). |

## Converted to a type

- `iam_user_secret_valid` takes `&RateLimitGuard`. A handler cannot check a user secret without a rate limit guard. `every_secret_check_in_a_handler_enters_a_rate_limit_guard_first` still covers `bcrypt::verify` and `probe_key`.
- `BootstrapAuthority` has a private field and a private constructor in `password.rs`. The compiler refuses a forged token, so the cross-file text scan is gone.

## Could not convert

- `LogicalFacts` has `pub` fields and is built by literal in many files. A private constructor needs accessors in all of them.
- `only_install_bootstrap_hash_writes_the_live_hash`: the live hash is a `pub` field of `AdminState`.
- `spool.rs`, `multipart.rs`, `storage/encrypting`, `s3_router.rs`: other work edits these files. Not touched.
- String, SQL, UI and workflow guards: no Rust type can carry the rule.

## All text guards

| Guard | Rule | Can a type carry it? | Does a rename defeat it? | Fix |
|---|---|---|---|---|
| `api/admin/config/password.rs` `only_install_bootstrap_hash_writes_the_live_hash` | Only `install_bootstrap_hash` writes the live hash | Partly: `AdminState` fields are `pub` | Yes | S |
| `api/admin/config/password.rs` `password_change_never_rekeys_the_config_db` | password.rs never calls `rekey` | No | Text of the file | T |
| `api/admin/config/password.rs` `the_recovery_copy_is_private_and_removed_on_drop` | Recovery copy mode 0600, removed on drop | No (a runtime property, tested by behaviour) | Partly | T |
| `api/admin/config/transition.rs` `the_transition_runs_no_oidc_discovery` | No network call under the config write guard | No | Yes | S |
| `api/admin/config/transition.rs` `commit_iam_fails_only_before_its_first_write` | `commit_iam` fallible only before its first write | Partly (return type) | Yes | S |
| `api/admin/config/write.rs` `nothing_acts_on_a_masked_view` | Writer closures are plain `FnOnce` | Yes, and it is: the bound is the rule | No (checks the signature text) | N |
| `api/admin/config/write.rs` `persist_refusals_come_before_the_transition` | `check_persistable` runs before the transition | Partly (a proof token) | Yes | N |
| `api/admin/error.rs` `a_missing_config_db_is_always_no_config_db` | No hand-written "config db unavailable" message | No | Yes (the message text is the subject) | N |
| `api/admin/extract.rs` `admin_handlers_use_admin_extractors` | Handlers take `AdminJson`/`AdminQuery` | No (axum signature) | Yes | N |
| `api/admin/objects.rs` `the_admin_entry_checks_name_the_kind_of_their_write` | Entry checks pass a `WriteKind` | Done: `WriteKind` argument | Yes | S |
| `api/admin/path_guard.rs` `admin_inputs_use_validated_types` | Request structs use validated types | Done in part (the types) | Lists structs by name: fails when one vanishes | N |
| `api/errors.rs` `every_engine_storage_and_codec_error_has_its_wire_answer` | Every error variant has a wire row | No | No (scans the enums) | N |
| `api/errors.rs` `every_variant_is_constructed_somewhere` | Every `S3Error` variant has a producer | No | No (scans the enum) | N |
| `api/errors.rs` `no_log_event_uses_a_target_outside_the_crate` | No foreign `tracing` target | No | No (a ban on a pattern, not a name) | R |
| `api/errors.rs` `the_error_bridges_have_no_catch_all_arm` | No `_ =>` in the three bridges | No (the lint `wildcard_enum_match_arm` is stricter) | Yes | N |
| `api/handlers/form_post_tests.rs` `no_form_part_is_read_whole` | No `Field::bytes`/`text` in form POST | No | Yes | S |
| `api/handlers/form_post_tests.rs` `request_bodies_are_never_collected_whole` | No `to_bytes` of a request body | No | Yes | S |
| `api/handlers/form_post_tests.rs` `the_file_is_ingested_only_after_the_signature_and_the_policy` | Order of calls in the form handler | Partly (typestate) | Yes | S |
| `api/handlers/status.rs` `every_503_site_is_classified_and_every_global_one_has_a_readiness_row` | Each 503 site has a readiness row | No | Yes | S |
| `api/handlers/status.rs` `the_readiness_probe_timeouts_fit_the_worst_case` | Operator and chart timeouts cover the probe | No (two YAML/Rust constants) | Yes | T |
| `api/request_target.rs` `pre_s3s_decision_points_do_not_decode_by_hand` | No hand split of the query or path | No | No (a ban on patterns) | R |
| `api/s3s_hooks.rs` `the_authorization_verdict_is_answered_after_the_identity_is_verified` | `check` verifies before it refuses | Partly (proof token) | Yes | S |
| `background.rs` `the_binary_spawns_background_loops_supervised` | No bare `tokio::spawn` in main/startup | No | Yes | S |
| `config/check.rs` `boot_and_apply_both_run_the_resolution_check` | Boot and apply both call the check | No | Yes (a caller list) | N |
| `config/env_overrides.rs` `override_code_reads_the_environment_only_through_the_lookup` | No `std::env` in override code | No (clippy.toml covers `std::env::var`) | Yes | S |
| `config/lenient.rs` `scalar_fields_of_buffered_shapes_accept_env_strings` | Buffered enums use lenient scalars | No | Yes (struct names) | N |
| `config/limits.rs` `the_spool_budget_has_one_rule` | No spool default as a number | No | Yes | S |
| `config/tests/effective_backend_tests.rs` `effective_backend_rule_has_one_home` | Backend rule only in `effective_backend_for_bucket` | No | Yes | S |
| `config/tests/effective_backend_tests.rs` `bucket_encryption_rule_has_one_home` | Encryption rule only in `encryption_for_bucket` | No | Yes | S |
| `config/tests/effective_backend_tests.rs` `named_backends_are_added_in_one_place` | `.backends.push` only in `add_named_backend` | Partly (private field) | Yes | S |
| `config/tests/encryption_site_guard_tests.rs` `every_encryption_site_goes_through_the_visitor` | Each field with an encryption config has a visitor site | No | No (scans fields) | N |
| `config/tests/encryption_site_guard_tests.rs` `key_ids_have_one_resolver` | A key id comes from `resolve_site_keys` only | No | Yes | S |
| `config/tests/env_copy_tests.rs` `every_copy_of_a_possible_credential_is_classified` | Each credential copy is classified | No | No (scan found) | N |
| `config/tests/general.rs` `every_dgp_literal_in_src_is_registered` | Each `DGP_*` literal is registered | No | No (literals) | N |
| `config/tests/general.rs` `every_registered_env_var_is_documented` | Each variable is in the reference doc | No | No | T |
| `config/tests/general.rs` `every_tunable_is_read_by_its_owner` | Each tunable field has a reader | No | No (scans the table) | N |
| `config/tests/general.rs` `fatal_auth_help_is_yaml` | Fatal auth help is YAML | No | No | T |
| `config_db/iam_merge.rs` `hand_written_transactions_go_through_immediate_tx` | A `BEGIN` only in `immediate_tx` | Partly | Yes | S |
| `config_db/jobs_db/tests.rs` `node_local_sql_never_runs_on_the_config_db` | No job SQL next to `ConfigDb` | No | No (scan found) | N |
| `config_db_sync.rs` `boot_sites_judge_the_coordination_bucket_through_one_rule` | One rule at the boot sites | No | Yes | N |
| `config_db_sync.rs` `every_coordination_writer_reads_the_shared_profile_cell` | Writers share one profile cell | No | Yes | N |
| `config_db_sync.rs` `only_settle_coordination_exits_the_process_on_a_coordination_verdict` | Only `settle_coordination` ends the process | No | Yes | S |
| `config_sections.rs` `gui_lifecycle_defaults_are_the_server_defaults` | UI defaults equal server defaults | No | No | T |
| `config_sections.rs` `gui_replication_defaults_are_the_server_defaults` | UI defaults equal server defaults | No | No | T |
| `coordination/lease.rs` `one_shot_lease_owners_use_the_releasing_acquire` | One-shot owners use the releasing acquire | No | Yes | S |
| `deltaglider/engine/disk_gate_tests.rs` `every_reference_write_forgets_the_kept_file` | Reference writes drop the kept file | No | Yes | S |
| `deltaglider/engine/disk_gate_tests.rs` `every_spool_acquisition_is_classified` | Each spool acquisition is in `SPOOL_SITES` | No | No (both directions) | N |
| `deltaglider/engine/disk_gate_tests.rs` `every_storing_verb_asks_the_store_gate_and_no_delete_does` | Storing verbs ask the store gate | No | Yes | S |
| `deltaglider/engine/disk_gate_tests.rs` `spool_response_streams_are_made_in_one_charging_function` | One charging function | No | Yes | S |
| `deltaglider/engine/disk_gate_tests.rs` `the_gated_acquire_wrappers_take_the_admission` | Gated wrappers take the verdict by value | Done: signature is the rule | Yes | S |
| `deltaglider/engine/list.rs` `inline_heads_have_few_callers` | Few callers of the inline HEAD | No | Yes | S |
| `deltaglider/engine/store_plan_tests.rs` `store_pipeline_sets_user_metadata_through_the_hint_filter` | Metadata set through `set_user_metadata` | Partly (private field) | Yes | S |
| `deltaglider/engine/usage.rs` `priors_outside_the_engine_are_read_ahead_or_gated` | Hand-built priors are gated | No | Yes | S |
| `deltaglider/engine/usage.rs` `store_commits_record_the_counter_before_the_next_await` | `record` before the next await | No | Yes | S |
| `deltaglider/engine/write_cost_tests.rs` `buffered_put_bodies_are_not_copied` | No copy of a buffered body | No | Yes (file list) | N |
| `deltaglider/spool.rs` `only_create_private_dir_makes_a_spool_directory` | Only `create_private_dir` creates a spool dir | Partly | Yes | K (skip list) |
| `demo.rs` `spa_route_segments_match_the_ui_router_table` | Rust list equals the UI table | No | No (reads the TS) | T |
| `disk_watch/tests.rs` `readiness_does_not_read_the_disk_level` | `/_/ready` never reads the disk level | No | Yes | S |
| `disk_watch/tests.rs` `the_monitor_uses_the_timed_probe` | Monitor probes through `TimedProbe` | No | Yes | S |
| `guards/api.rs` `every_s3_text_input_is_length_checked` | Inputs are length checked | No | No | N |
| `guards/api.rs` `outbound_http_clients_come_from_the_one_guarded_builder` | One builder of outbound clients | No | Yes | S |
| `guards/api.rs` `request_audits_carry_the_request_headers` | Audits carry headers | No | Yes | S |
| `guards/api.rs` `the_s3_plane_never_writes_a_record` | S3 plane writes traffic only | No | Yes | N |
| `guards/auth.rs` `a_rate_limit_guard_site_keeps_the_lockout_answer` | Guard sites keep the lockout answer | No | No (scan found) | N |
| `guards/auth.rs` `admitted_has_one_constructor` | `Admitted::new` has one caller | Done: private constructor; the guard checks the callers list | Yes | N |
| `guards/auth.rs` `audit_lines_are_written_only_by_the_audit_module` | No hand-written audit line | No | No | N |
| `guards/auth.rs` `client_entry_points_use_the_client_write_gate` | Client entry points name the client gate | No | Yes | S |
| `guards/auth.rs` `declarative_reconcile_rebuilds_the_live_providers` | Reconcile rebuilds providers | No | Yes | S |
| `guards/auth.rs` `every_function_that_authorizes_a_resource_asks_the_admission_rules` | IAM check implies admission check | No | Yes | S |
| `guards/auth.rs` `every_secret_check_in_a_handler_enters_a_rate_limit_guard_first` | Secret check after a rate limit guard | YES: `iam_user_secret_valid` takes `&RateLimitGuard` | Not any more for it | C |
| `guards/auth.rs` `every_user_removing_path_checks_the_lockout_rule_first` | Lockout rule before a removal | No | Yes | S |
| `guards/auth.rs` `no_handler_authorises_by_a_display_name` | No decision on `triggered_by` | No | Yes | S |
| `guards/auth.rs` `one_admission_verdict` | Only `src/admission/` evaluates the chain | Partly | Yes | S |
| `guards/auth.rs` `only_would_lock_out_decides_a_config_lockout` | Only `would_lock_out` calls the rule | No | Yes | S |
| `guards/auth.rs` `the_ui_never_authorises_by_a_display_name` | UI never compares `triggered_by` | No | No | T |
| `guards/boot.rs` `the_runtime_never_waits_for_blocking_tasks_without_a_bound` | `shutdown_timeout` ends the runtime | No | Yes | S |
| `guards/ci.rs` `container_job_steps_with_bash_syntax_name_their_shell` | Container steps name a shell | No | No | T |
| `guards/ci.rs` `deployment_pins_follow_the_proxy_version` | Pins equal the Cargo version | No | No | T |
| `guards/ci.rs` `dockerfile_rust_matches_the_pinned_toolchain` | Dockerfile Rust equals the toolchain | No | No | T |
| `guards/ci.rs` `every_lib_test_that_reads_ui_or_docs_runs_in_the_ui_scope` | UI-scope list is complete | No | No | T |
| `guards/config.rs` `a_new_bootstrap_hash_needs_a_bootstrap_authority` | `install_bootstrap_hash` takes the token | YES (done before) | No | C |
| `guards/config.rs` `admin_text_meets_env_references_only_through_the_judge` | `admit_*` judge runs first | No | Yes | S |
| `guards/config.rs` `custom_deserializers_carry_their_own_schema` | Custom `Deserialize` has its own schema | No | No | N |
| `guards/config.rs` `no_plaintext_reads_remains` | Removed field has no code | n/a (absence) | No | R |
| `guards/config.rs` `removed_config_shapes_do_not_exist` | Removed names have no code | n/a (absence) | No | R |
| `guards/config.rs` `the_bootstrap_authority_is_made_only_in_its_own_module` | Only `password.rs` makes the token | YES: converted, the private field is the rule | Not any more | C |
| `guards/config.rs` `the_frozen_set_is_made_at_load_and_judged_by_every_writer` | Frozen set assigned at load | Partly | Yes | S |
| `guards/engine.rs` `deletes_of_many_keys_go_through_delete_batch` | Many keys use `delete_batch` | No | Yes | N |
| `guards/engine.rs` `every_door_that_reads_large_objects_sets_a_spool_scope` | Doors set a spool scope | No | Yes | S |
| `guards/engine.rs` `every_engine_write_takes_an_admission` | Engine writes take `&Admitted` | Done: signature | Yes | S |
| `guards/engine.rs` `stored_bodies_are_never_heap_loaded` | No heap load of a stored body | No | Yes | R |
| `guards/engine.rs` `whole_object_reads_are_marked_small` | `// small:` marks whole reads | No | Yes | S |
| `guards/iam_tail.rs` `a_committed_iam_write_reaches_the_sync_and_the_audit` | IAM write is followed by sync and audit | No | Yes | N |
| `guards/jobs.rs` `job_pages_are_made_by_the_one_from_impl` | `KeyPage` from one `From` impl | Partly | Yes | S |
| `guards/jobs.rs` `job_spine_sql_lives_only_in_the_job_store` | SQL on the spine only in `job_store` | No | No (scan found) | N |
| `guards/jobs.rs` `the_principal_guard_sees_an_ungated_read` | Fixture proof of the guard | No | No | N |
| `guards/jobs.rs` `the_v1_run_tables_are_named_only_by_the_v1_to_v2_step` | v1 tables only in the step | No | No (scan found) | N |
| `guards/schema.rs` `served_schema_accepts_the_example_lifecycle_block` | Example YAML validates | No | No | T |
| `guards/selection.rs` `globset_is_named_only_by_the_selector_and_admission` | `globset` only in two modules | No | Yes | S |
| `guards/selection.rs` `one_definition_of_a_user_object` | `is_user_object_key` is the one rule | No | Yes | S |
| `guards/storage.rs` `no_v1_encryption_format_remains` | v1 names are gone | n/a (absence) | No | R |
| `guards/storage.rs` `size_dependent_requests_carry_their_own_timeouts` | Big requests carry timeouts | No | Yes | S |
| `guards/storage.rs` `the_seal_key_is_named_only_where_a_sealed_shape_is_handled` | `dg-sealed` only in listed files | No | Yes (files) | T |
| `guards/tests_harness.rs` `spool_budget_waits_are_proved_by_the_queue_not_a_deadline` | Tests use `without_waiting` | No | Yes | S |
| `guards/tests_harness.rs` `test_ci_requires_minio_wherever_it_starts_it` | CI sets the MinIO flag | No | No | T |
| `guards/tests_harness.rs` `test_every_root_skip_runs_in_the_nonroot_ci_job` | Root skips run non-root | No | No | T |
| `guards/tests_harness.rs` `test_fixtures_come_from_the_write_path` | No literal metadata in tests | No | No | N |
| `guards/tests_harness.rs` `test_mode_bit_fault_tests_skip_through_root_skip` | Mode-bit tests call `root_skip` | No | Yes | S |
| `guards/tests_harness.rs` `test_sdk_clients_do_not_retry` | Test SDK clients do not retry | No | No | N |
| `iam/compiled.rs` `the_compiled_evaluator_never_calls_the_recursive_matcher` | No `wildcard_match` call | No | Yes | S |
| `iam/middleware.rs` `the_middleware_never_answers_a_request_itself` | Middleware never answers | No | No | N |
| `maintenance/conversion.rs` `the_boot_opens_a_window_only_after_the_record_and_a_whole_scan` | Window opens after the record | Partly | Yes | S |
| `maintenance/probes.rs` `the_boot_installs_the_probes_through_one_function` | One install function | No | Yes | S |
| `maintenance/worker.rs` `nothing_but_the_spool_reads_the_disk_level_alone` | One answer to the spool refusal | No | Yes | S |
| `maintenance/worker.rs` `only_the_job_steps_that_store_bytes_ask_the_disk` | Only storing steps ask the disk | No | Yes | S |
| `maintenance/worker_cost_tests.rs` `maintenance_jobs_reuse_their_reads` | Jobs use `head_listed` | No | Yes | S |
| `metrics.rs` `no_registration_error_is_ignored` | No `let _ = registry..register` | No (clippy `let_underscore_must_use` is the type route) | No | N |
| `multipart/tests.rs` `the_uploads_lock_is_never_held_for_file_io` | No file I/O under the `uploads` lock | Partly | Yes | K (skip list) |
| `rate_limiter.rs` `every_per_peer_count_uses_the_one_bucket_rule` | `peer_bucket` is the rule | No | Yes | S |
| `s3_adapter_s3s/mod.rs` `the_s3_request_path_never_awaits_the_config_lock` | No config lock await on the S3 path | No | No (file list) | N |
| `s3_adapter_s3s/object.rs` `lists_check_buckets_through_the_cache` | Lists use the cached check | No | Yes | S |
| `s3_adapter_s3s/object.rs` `object_verbs_check_buckets_through_the_cache` | Verbs use the cached check | No | Yes | S |
| `s3_adapter_s3s/read_cost_tests.rs` `the_get_verb_opens_the_object_with_its_metadata` | GET uses `retrieve_stream_fresh` | No | Yes | S |
| `s3_adapter_s3s/tests.rs` `client_writes_take_the_object_lock_after_the_body` | Body before lock | Partly (typestate) | Yes | S |
| `s3_adapter_s3s/tests.rs` `every_client_body_passes_the_checksum_check` | Bodies pass the checksum check | No | Yes | S |
| `selection_pin_tests.rs` `a_rule_prefix_bounds_routing_and_the_mirror` | Golden file of selection | No | No | T |
| `selection_pin_tests.rs` `which_events_go_where_with_which_request` | Golden file | No | No | T |
| `selection_pin_tests.rs` `which_keys_each_rule_consumer_selects` | Golden file | No | No | T |
| `single_flight.rs` `single_flights_use_the_shared_primitive` | No hand-made single flight | No | Yes | S |
| `storage/encrypting/tests.rs` `follow_up_reads_are_pinned_to_the_first_read` | Second read uses `pinned_range` | No | Yes | K (skip list) |
| `storage/fake_s3.rs` `fake_s3_tests_cut_requests_at_a_request` | Tests cut at a request | No | No | N |
| `storage/filesystem/mod.rs` `wrappers_forward_the_new_key_refusal` | Wrappers forward `new_key_refusal` | Done: no trait default would do it | Yes | S |
| `storage/filesystem/scan.rs` `listing_code_never_collects_a_read_dir` | No `collect` of `read_dir` | No | Yes | S |
| `storage/filesystem/tests.rs` `only_new_and_create_bucket_call_create_dir_all` | Writes use `ensure_dir` | No | Yes | S |
| `storage/list_size_cache.rs` `logical_facts_of_is_the_only_constructor_from_metadata` | `LogicalFacts::of` is the only constructor | No: fields are `pub` and built by literal in many files | Yes | S |
| `storage/mod.rs` `only_migrate_defers_fsync` | Only migrate uses `with_deferred_fsync` | No | Yes | S |
| `storage/s3/body.rs` `a_missing_content_length_is_never_read_as_zero` | Length read through `body_span` | No | Yes | S |
| `storage/s3/listing.rs` `every_token_loop_stops_without_a_token` | Token loops use `truncated_without_token` | No | Yes | S |
| `storage/s3/objects.rs` `s3_backend_retries_only_the_unidentified_400` | Retry only `is_unidentified_400` | No | Yes | S |
| `storage/s3/tests.rs` `test_backends_take_a_unique_scope` | Tests use `test_scope` | No | Yes | S |
| `storage/s3/timing.rs` `every_s3_client_is_built_by_the_request_timer` | Clients built by `RequestTimer` | No | Yes | S |
