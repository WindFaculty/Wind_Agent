//! `setting.get`, `setting.update` and topic `setting`: host settings split
//! into named sections, patched per section on top of the v3 settings file.

mod convert;
mod view;

use sha2::{Digest, Sha256};
use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::setting::{
    Setting, SettingEvent, SettingGet, SettingGetResult, SettingTopic, SettingUpdate,
    SettingUpdateParams,
};
use windagent_api_v4::value::SafeU64;
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::{Bridge, Result, error};
use crate::setting::ops::{SettingError, apply_settings, check_settings};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<SettingGet, _, _>(|b, _| async move { Ok(get(&b)) });
    router.handle::<SettingUpdate, _, _>(|b, p| async move { update(&b, p).await });
}

/// The settings as v4 shows them. The revision is a hash of that view, so a
/// host change the page does not show (a model switched off, a key the host
/// does not know) never makes the next save a conflict.
fn current(settings: &v3::HostSettings) -> Setting {
    let mut setting = view::setting_view(settings, 0);
    let digest = Sha256::digest(serde_json::to_vec(&setting).unwrap_or_default());
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    setting.revision = SafeU64::new(u64::from_be_bytes(head) & SafeU64::MAX);
    setting
}

fn get(bridge: &Bridge) -> SettingGetResult {
    let watermark = bridge.hub.watermark::<SettingTopic>(None);
    SettingGetResult {
        setting: current(&bridge.state.settings_snapshot()),
        watermark,
    }
}

async fn update(bridge: &Bridge, params: SettingUpdateParams) -> Result<Setting> {
    let state = &bridge.state;
    let _guard = state.settings_lock.lock().await;
    let mut next = state.settings_snapshot();
    let current_revision = current(&next).revision;
    if let Some(expected) = params.expected_revision
        && expected != current_revision
    {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Cài đặt đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.",
        )
        .with_details(ErrorDetails {
            current_revision: Some(current_revision),
            ..ErrorDetails::default()
        }));
    }
    convert::apply_patch(&mut next, params)?;
    check_settings(state.models(), &next)
        .await
        .map_err(|failure| error::from_v3(SettingError::into_rpc(failure)))?;
    crate::base::settings::save_settings(&state.profile_root, &next).map_err(error::internal)?;
    apply_settings(state, next.clone())
        .await
        .map_err(|failure| error::from_v3(SettingError::into_rpc(failure)))?;
    let setting = current(&next);
    bridge
        .hub
        .publish::<SettingTopic>(None, &SettingEvent::Updated(setting.clone()));
    Ok(setting)
}
