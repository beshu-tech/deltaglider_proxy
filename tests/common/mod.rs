// SPDX-License-Identifier: BUSL-1.1

//! Shared test infrastructure for integration tests
//!
//! Provides TestServer (filesystem and S3 backends), data generators,
//! and MinIO availability gating.

mod backup;
mod data;
mod http;
mod iam;
mod jobs;
#[macro_use]
mod minio;
mod server;
mod signed_http;

pub use backup::*;
pub use data::*;
pub use http::*;
pub use iam::*;
pub use jobs::*;
pub use minio::*;
pub use server::*;
pub use signed_http::{sign_raw, sign_raw_with, S3Http, S3RequestBuilder, S3Requests};
