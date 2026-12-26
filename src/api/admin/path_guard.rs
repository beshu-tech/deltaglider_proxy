// SPDX-License-Identifier: BUSL-1.1

//! Validated bucket / object-path inputs for admin handlers (S6).
//!
//! Admin handlers call the engine directly, so s3s never checks their bucket
//! names. On the filesystem backend `root.join("/etc")` is `/etc` and
//! `root.join("../x")` leaves the data root. These newtypes validate at
//! deserialization: a request that names a bad bucket or path never reaches
//! a handler body. `admin_inputs_use_validated_types` (below) scans the admin
//! request structs so a new `bucket: String` field cannot slip in.

use serde::Deserialize;

/// Bucket name that passes the S3 naming rules (`security::validate_bucket_name`).
/// Opaque: a handler reads the name only through [`AdminBucket::admit`],
/// which also refuses the coordination bucket (review B3: four endpoints
/// skipped a per-handler check).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct AdminBucket(String);

impl AdminBucket {
    /// Admit the bucket for this request: `403` for the coordination
    /// bucket, which no admin request may read or write.
    pub(crate) fn admit(
        self,
        state: &super::AdminState,
    ) -> Result<crate::bucket_policy::ClientBucket, super::AdminError> {
        super::admit_bucket(state, &self.0)
    }
}

/// Object key or prefix with no path-escape shape (see [`check_object_path`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(try_from = "String")]
pub struct AdminObjectPath(String);

/// The bucket-name rule for admin inputs.
pub fn check_bucket(name: &str) -> Result<(), String> {
    crate::security::validate_bucket_name(name).map_err(|e| format!("invalid bucket name: {e}"))
}

/// The key/prefix rule for admin inputs: no leading `/` (absolute path), no
/// `.` or `..` segment (directory escape), no NUL. Empty is allowed (whole
/// bucket). `a//b` stays allowed: legacy S3 objects with empty segments must
/// stay reachable for cleanup; the filesystem backend refuses them itself.
pub fn check_object_path(p: &str) -> Result<(), String> {
    if p.starts_with('/') {
        return Err(format!("invalid path {p:?}: must not start with '/'"));
    }
    if p.contains('\0') {
        return Err("invalid path: contains NUL".into());
    }
    if p.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(format!(
            "invalid path {p:?}: '.' and '..' segments are not allowed"
        ));
    }
    Ok(())
}

impl TryFrom<String> for AdminBucket {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        check_bucket(&s)?;
        Ok(Self(s))
    }
}

impl TryFrom<String> for AdminObjectPath {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        check_object_path(&s)?;
        Ok(Self(s))
    }
}

macro_rules! str_newtype {
    ($t:ty) => {
        impl std::ops::Deref for $t {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }
        impl AsRef<str> for $t {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
        impl std::fmt::Display for $t {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl serde::Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.0)
            }
        }
        impl $t {
            pub fn into_string(self) -> String {
                self.0
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}
str_newtype!(AdminObjectPath);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_rule_refuses_path_shapes() {
        for bad in ["/etc", "../x", "..", ".", "a/b", "", "Upper", "a\0b"] {
            assert!(check_bucket(bad).is_err(), "{bad:?} must be refused");
        }
        for ok in ["releases", "db-archive", "a.b.c"] {
            assert!(check_bucket(ok).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn object_path_rule_refuses_escapes() {
        for bad in [
            "/abs/other",
            "../../etc",
            "a/../b",
            "a/./b",
            "..",
            ".",
            "a\0b",
        ] {
            assert!(check_object_path(bad).is_err(), "{bad:?} must be refused");
        }
        for ok in ["", "a", "a/b/", "a//b", "..a/b..", "v1.0/x.tar"] {
            assert!(check_object_path(ok).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn deserialize_rejects_bad_values() {
        assert!(serde_json::from_str::<AdminBucket>(r#""/etc""#).is_err());
        assert!(serde_json::from_str::<AdminObjectPath>(r#""../x""#).is_err());
        let b: AdminBucket = serde_json::from_str(r#""releases""#).unwrap();
        assert_eq!(b, AdminBucket("releases".into()));
    }

    /// The path-shaped `String` fields of the inbound structs in `src`
    /// (`fname:Struct.field`), and raw `Path<String>` buckets. A struct
    /// that derives `Deserialize` is inbound, whatever else it derives
    /// (SEC F-06: a `Serialize, Deserialize` request struct was skipped).
    fn offenders(src: &str, fname: &str) -> Vec<String> {
        let mut offenders = Vec::new();
        let lines: Vec<&str> = src.lines().collect();
        for (n, l) in lines.iter().enumerate() {
            // A raw `Path<String>` bucket is fine only when the handler
            // runs `check_bucket` on it at once.
            let checked_at_once = lines[n..(n + 16).min(lines.len())]
                .iter()
                .any(|l| l.contains("check_bucket("));
            if l.contains(concat!("Path(bucket): ", "Path<String>"))
                && fname != "path_guard.rs"
                && !checked_at_once
            {
                offenders.push(format!("{fname}:{}: Path<String> bucket", n + 1));
            }
        }
        let mut i = 0;
        while i < lines.len() {
            let l = lines[i].trim();
            if !(l.starts_with("#[derive(") && l.contains("Deserialize")) {
                i += 1;
                continue;
            }
            // Find the struct line, then scan fields to the closing brace.
            let mut j = i + 1;
            while j < lines.len() && !lines[j].contains("struct ") && !lines[j].contains("enum ") {
                j += 1;
            }
            if j >= lines.len() || lines[j].contains("enum ") {
                i = j;
                continue;
            }
            let name = lines[j]
                .split("struct ")
                .nth(1)
                .unwrap_or("")
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or("")
                .to_string();
            let mut k = j + 1;
            while k < lines.len() && !lines[k].trim_start().starts_with('}') {
                let f = lines[k].trim().trim_start_matches("pub ");
                if let Some((field, ty)) = f.split_once(':') {
                    let field = field.trim();
                    let pathy = field == "bucket"
                        || field == "buckets"
                        || field.ends_with("_bucket")
                        || field.ends_with("prefix")
                        || field == "key"
                        || (field.ends_with("_key") && !field.contains("access_key"))
                        || field == "relative"
                        || field == "keys";
                    if pathy && ty.contains("String") {
                        offenders.push(format!("{fname}:{name}.{field}"));
                    }
                }
                k += 1;
            }
            i = k;
        }
        offenders
    }

    #[test]
    fn a_struct_that_derives_deserialize_is_inbound() {
        for derive in [
            "#[derive(Deserialize)]",
            "#[derive(Serialize, Deserialize)]",
            "#[derive(Debug, Clone, Serialize, Deserialize)]",
            "#[derive(Deserialize, Serialize)]",
        ] {
            let src = format!("{derive}\nstruct X {{\n    bucket: String,\n}}\n");
            assert_eq!(offenders(&src, "f.rs"), ["f.rs:X.bucket"], "{derive}");
        }
        let response = "#[derive(Serialize)]\nstruct Y {\n    bucket: String,\n}\n";
        assert!(offenders(response, "f.rs").is_empty());
    }

    /// Source guard: every inbound admin request struct (derives
    /// Deserialize) that carries a bucket / prefix / key must use the
    /// validated types. Plain `String` there is the S6 defect.
    #[test]
    fn admin_inputs_use_validated_types() {
        // Fields that are not storage paths (UI hints, synthetic trace
        // input), and response structs that also derive Deserialize.
        const ALLOW: &[&str] = &[
            "auth.rs:BrowserSessionConnectRequest.bucket",
            "auth.rs:OpenBrowserConnectRequest.bucket",
            // A JSON array (or a legacy list); download_zip checks each key.
            "objects.rs:ZipQuery.keys",
            // Encryption keys in a backup, not object keys.
            "backup.rs:SecretsEncryption.key",
            "backup.rs:SecretsEncryption.legacy_key",
            // The config DB key that recover-db tests, not an object key.
            "password.rs:RecoverDbRequest.config_db_key",
            // The run params that the proxy itself writes to the jobs DB
            // (after `StartScan` admitted the bucket and the prefix).
            "bucket_scan.rs:ScanParams.bucket",
            "bucket_scan.rs:ScanParams.prefix",
            // Response bodies, not request input.
            "delta_efficiency.rs:DeltaspaceReport.bucket",
            "delta_efficiency.rs:DeltaspaceReport.prefix",
            "delta_efficiency.rs:EfficiencyResponse.bucket",
        ];
        let mut found = Vec::new();
        for path in &crate::source_scan::rust_files("src/api/admin") {
            let src = std::fs::read_to_string(path).unwrap();
            let fname = path.file_name().unwrap().to_string_lossy().to_string();
            found.extend(
                offenders(&src, &fname)
                    .into_iter()
                    .filter(|o| !ALLOW.contains(&o.as_str())),
            );
        }
        assert!(
            found.is_empty(),
            "admin request fields must use AdminBucket / AdminObjectPath, found String: {found:?}"
        );
    }
}
