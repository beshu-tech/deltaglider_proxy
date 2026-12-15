// SPDX-License-Identifier: BUSL-1.1

//! The source guards, one module per area. The source scanner finds the
//! files by their `#[cfg(test)]` module lines, so each one keeps its own.

#[cfg(test)]
mod api;
#[cfg(test)]
mod auth;
#[cfg(test)]
mod boot;
#[cfg(test)]
mod ci;
#[cfg(test)]
mod config;
#[cfg(test)]
mod coordination;
#[cfg(test)]
mod engine;
#[cfg(test)]
mod iam_tail;
#[cfg(test)]
mod jobs;
#[cfg(test)]
mod schema;
#[cfg(test)]
mod selection;
#[cfg(test)]
mod storage;
#[cfg(test)]
mod tests_harness;
#[cfg(test)]
mod text;
#[cfg(test)]
mod time;
