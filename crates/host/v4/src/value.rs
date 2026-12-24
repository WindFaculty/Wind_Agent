//! Numbers and versions of files, in the types of the domains and of v4.

use windagent_api_v4::value::{FileVersion, SafeU64};

pub fn num(value: windagent_types::SafeU64) -> SafeU64 {
    SafeU64::new(value.get())
}

pub fn domain_num(value: SafeU64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(value.get())
}

pub fn file_version(token: windagent_types::VersionToken) -> FileVersion {
    FileVersion {
        sha256: token.sha256,
        size: num(token.size),
        mtime_ms: num(token.mtime_ms),
    }
}

pub fn domain_file_version(version: FileVersion) -> windagent_types::VersionToken {
    windagent_types::VersionToken {
        sha256: version.sha256,
        size: domain_num(version.size),
        mtime_ms: domain_num(version.mtime_ms),
    }
}
