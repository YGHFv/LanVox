//! Closed Linux command contract. Tokens compare snapshots, never authority.
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
pub(crate) const PRODUCT_ENABLED: bool = false;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartConfig {
    pub context_id: String,
    pub expected_sequence: String,
    pub instance_id: String,
    pub max_width: u16,
    pub max_height: u16,
    pub target_fps: u8,
}
impl StartConfig {
    pub(crate) fn validate(&self) -> bool {
        token(&self.context_id)
            && token(&self.instance_id)
            && decimal(&self.expected_sequence).is_some()
            && self.max_width == 1920
            && self.max_height == 1080
            && self.target_fps == 15
    }
}
pub(crate) fn decimal(value: &str) -> Option<u64> {
    if value.is_empty()
        || value.len() > 20
        || !value.bytes().all(|b| b.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return None;
    }
    value.parse().ok()
}
fn token(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|b| (33..=126).contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Status {
    pub schema: u8,
    pub supported: bool,
    pub backend: Option<&'static str>,
    pub instance_id: String,
    pub sequence: String,
    pub context_id: Option<String>,
    pub operation_id: Option<String>,
    pub phase: &'static str,
    pub cleanup: &'static str,
    pub publication: &'static str,
    pub reason: Option<&'static str>,
    pub can_start: bool,
}
impl Status {
    pub(crate) fn unsupported() -> Self {
        Self {
            schema: 1,
            supported: false,
            backend: None,
            instance_id: "linux-share-disabled-v1".into(),
            sequence: "0".into(),
            context_id: None,
            operation_id: None,
            phase: "unsupported",
            cleanup: "unknown",
            publication: "none",
            reason: Some("unsupported_platform"),
            can_start: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_decimal_and_first_version_config_fail_closed() {
        for bad in [
            "",
            "00",
            "01",
            "-1",
            "1e2",
            "1.0",
            "18446744073709551616",
            " 1",
        ] {
            assert_eq!(decimal(bad), None);
        }
        assert_eq!(decimal("18446744073709551615"), Some(u64::MAX));
        let mut config = StartConfig {
            context_id: "context".into(),
            expected_sequence: "0".into(),
            instance_id: "instance".into(),
            max_width: 1920,
            max_height: 1080,
            target_fps: 15,
        };
        assert!(config.validate());
        config.target_fps = 30;
        assert!(!config.validate());
        assert!(serde_json::from_str::<StartConfig>(r#"{"context_id":"c","expected_sequence":"0","instance_id":"i","max_width":1920,"max_height":1080,"target_fps":15,"extra":true}"#).is_err());
    }
    #[test]
    fn disabled_dto_has_exact_contract_and_no_capability() {
        let value = serde_json::to_value(Status::unsupported()).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 12);
        assert_eq!(value["can_start"], false);
        assert_eq!(value["cleanup"], "unknown");
        assert!(value["operation_id"].is_null());
    }
}
