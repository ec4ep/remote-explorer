//! Drive API error responses to [`DriveError`] (ADR-004 §11, SPEC-drive-channel DC5).
//! Source: https://developers.google.com/workspace/drive/api/guides/handle-errors
use crate::DriveError;
use serde_json::Value;

/// `error.errors[0].reason` of a JSON error body, when present.
fn reason(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    value
        .get("error")?
        .get("errors")?
        .as_array()?
        .first()?
        .get("reason")?
        .as_str()
        .map(str::to_owned)
}

/// Classifies a non-success response. Unknown 403 reasons are treated as lost access, which
/// callers handle like a missing object and never turn into a local delete (ADR-004 §7).
pub fn classify(status: u16, body: &[u8]) -> DriveError {
    match status {
        401 => DriveError::Unauthorized,
        403 => match reason(body).as_deref() {
            Some("userRateLimitExceeded" | "rateLimitExceeded") => DriveError::RateLimited,
            Some("dailyLimitExceeded") => DriveError::DailyLimit,
            Some("storageQuotaExceeded") => DriveError::StorageQuota,
            Some("activeItemCreationLimitExceeded") => DriveError::ItemCreationLimit,
            Some("numChildrenInNonRootLimitExceeded") => DriveError::ChildrenLimit,
            _ => DriveError::NoAccess,
        },
        404 => DriveError::NotFound,
        409 => DriveError::AlreadyExists,
        410 => DriveError::InvalidPageToken,
        416 => DriveError::RangeNotSatisfiable,
        429 => DriveError::RateLimited,
        400 | 413 => DriveError::BadRequest,
        500..=599 => DriveError::Server,
        _ => DriveError::Malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(reason: &str) -> Vec<u8> {
        format!(
            r#"{{"error":{{"errors":[{{"domain":"usageLimits","reason":"{reason}","message":"m"}}],"code":403,"message":"m"}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn statuses_and_403_reasons_follow_the_adr_table() {
        let cases = [
            ("userRateLimitExceeded", DriveError::RateLimited),
            ("rateLimitExceeded", DriveError::RateLimited),
            ("dailyLimitExceeded", DriveError::DailyLimit),
            ("storageQuotaExceeded", DriveError::StorageQuota),
            (
                "activeItemCreationLimitExceeded",
                DriveError::ItemCreationLimit,
            ),
            (
                "numChildrenInNonRootLimitExceeded",
                DriveError::ChildrenLimit,
            ),
            ("appNotAuthorizedToFile", DriveError::NoAccess),
            ("insufficientFilePermissions", DriveError::NoAccess),
            ("somethingNew", DriveError::NoAccess),
        ];
        for (reason, expected) in cases {
            assert_eq!(classify(403, &body(reason)), expected, "{reason}");
        }
        assert_eq!(
            classify(403, b"<html>proxy page</html>"),
            DriveError::NoAccess
        );
        for (status, expected) in [
            (401, DriveError::Unauthorized),
            (404, DriveError::NotFound),
            (409, DriveError::AlreadyExists),
            (410, DriveError::InvalidPageToken),
            (416, DriveError::RangeNotSatisfiable),
            (429, DriveError::RateLimited),
            (400, DriveError::BadRequest),
            (413, DriveError::BadRequest),
            (500, DriveError::Server),
            (503, DriveError::Server),
            (302, DriveError::Malformed),
            (418, DriveError::Malformed),
        ] {
            assert_eq!(classify(status, b"{}"), expected, "{status}");
        }
    }

    #[test]
    fn malformed_error_bodies_never_panic() {
        for raw in [
            &b""[..],
            b"null",
            b"{\"error\":1}",
            b"{\"error\":{\"errors\":[]}}",
            b"\xff",
        ] {
            assert_eq!(classify(403, raw), DriveError::NoAccess);
        }
    }
}
