// SPDX-License-Identifier: BUSL-1.1

//! DeltaGlider Proxy - S3-compatible object storage with DeltaGlider deduplication
//!
//! This library provides the core functionality for the DeltaGlider Proxy S3 server.

// clippy.toml bans calls that production code makes in one place only (the
// sqlite gate, the spool, the SSRF-checked endpoint, ...). Tests may make
// them: a test temp dir is not a scratch file of the proxy.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod admin_entity;
pub mod admission;
pub mod api;
pub mod audit;
pub mod background;
pub mod bucket_policy;
pub mod budget_share;
pub mod capacity;
pub mod census;
pub mod cli;
pub mod client_refusal_log;
pub mod config;
pub mod config_apply;
pub mod config_db;
pub mod config_db_sync;
pub mod config_sections;
pub mod coordination;
pub mod cors;
pub mod data_dir_lock;
pub mod deltaglider;
pub mod disk_watch;
pub mod event_delivery;
pub mod event_outbox;
#[doc(hidden)]
pub mod fuzz_entry;
pub mod glob_filter;
pub mod iam;
pub mod init;
pub mod job_loop;
pub mod jobs;
pub mod lifecycle;
pub mod linear_glob;
pub mod logs;
pub mod maintenance;
pub mod metadata_cache;
pub mod metrics;
pub mod multipart;
pub mod names;
pub mod rate_limiter;
pub mod replication;
pub mod request_deadline;
pub mod s3_adapter_s3s;
pub mod security;
pub mod serve;
pub mod session;
pub mod shutdown;
pub(crate) mod single_flight;
pub mod slack_format;
pub mod sqlite_open;
pub mod storage;
pub mod strict_de;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod tls;
pub(crate) mod transfer;
pub mod transfer_plan;
pub mod types;
pub mod xml_text;
pub mod zip_stream;

#[cfg(test)]
mod test_root;

#[cfg(test)]
mod test_log_capture;

#[cfg(test)]
mod test_wait;

/// THE source scanner that every source guard uses (`src/source_scan.rs`).
#[cfg(test)]
pub(crate) mod source_scan;

/// The source guards, one file per area (`src/guards/`).
#[cfg(test)]
mod guards;
#[cfg(test)]
mod selection_pin_tests;
