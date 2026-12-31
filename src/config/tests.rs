// SPDX-License-Identifier: BUSL-1.1

//! Unit tests of `crate::config`, one file per concern.

#[cfg(test)]
mod bucket_encryption_tests;
#[cfg(test)]
mod config_file_writable_tests;
#[cfg(test)]
mod effective_backend_tests;
#[cfg(test)]
mod encryption_site_guard_tests;
#[cfg(test)]
mod env_copy_tests;
#[cfg(test)]
mod env_ref_reinsertion_tests;
#[cfg(test)]
mod env_ref_roundtrip_tests;
#[cfg(test)]
mod env_ref_typing_tests;
#[cfg(test)]
mod env_shadow_config_tests;
#[cfg(test)]
mod general;
#[cfg(test)]
mod log_level_env_tests;
#[cfg(test)]
mod prod_shape_tests;
#[cfg(test)]
mod replication_env_tests;
#[cfg(test)]
mod storage_identity_pin_tests;
#[cfg(test)]
mod tuning_pin_tests;
