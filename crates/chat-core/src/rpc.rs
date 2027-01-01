//! Command dispatcher shared by every host (Tauri desktop app, Flutter mobile app).
//!
//! Hosts forward `(command name, JSON request)` pairs; the reply is JSON. The command names
//! and request/response shapes are the contract documented in `app/src/lib/backend.ts`.

use std::rc::Rc;

use serde::Deserialize;
use serde_json::Value;

use crate::engine::{ConnState, Core, DndState, Inner};
use crate::engine::invites::{InvitePreview, JoinRequest, JoinResult, SetInviteRequest};
use crate::engine::security::{LoginRequestInfo, NewDeviceAlert};
use crate::engine::keytrans::{KtContactStatus, KtOverview};
use crate::engine::aliases::AliasList;
use crate::engine::assistant::{self as assistant, Assistant, AssistantConvState, AssistantSettings, AssistantSource, Connector, ProviderConnection};
use crate::engine::nearby::{self as nearby, NearbySettings, NearbySettingsPatch};
use crate::engine::transcripts::Transcript;
use crate::engine::translations::Translation;
use crate::engine::username_link::UsernameLink;
use crate::error::{CoreError, Result};
use crate::model::*;

#[derive(Deserialize)]
pub struct OptConvReq {
    #[serde(default)]
    conversation_id: Option<String>,
}
#[derive(Deserialize)]
pub struct RecordingIdReq {
    id: String,
}
#[derive(Deserialize)]
pub struct RecordingExportReq {
    id: String,
    dest_path: String,
}
#[derive(Deserialize)]
pub struct UrlReq {
    url: String,
}
#[derive(Deserialize)]
pub struct RegisterReq {
    server_url: String,
    password: String,
    device_name: String,
    /// Optional "25th word" (see crypto::apply_seed_passphrase).
    #[serde(default)]
    seed_passphrase: Option<String>,
}
#[derive(Deserialize)]
pub struct LoginReq {
    server_url: String,
    number: String,
    password: String,
    device_name: String,
    /// Two-step verification code, when the account has it enabled.
    #[serde(default)]
    totp: Option<String>,
}
#[derive(Deserialize)]
pub struct TotpCodeReq {
    code: String,
}
#[derive(Deserialize)]
pub struct RecoverReq {
    server_url: String,
    number: String,
    mnemonic: Vec<String>,
    new_password: String,
    device_name: String,
    #[serde(default)]
    seed_passphrase: Option<String>,
}
#[derive(Deserialize)]
pub struct PasskeyAddReq {
    password: String,
    attestation_object: String,
    credential_id: String,
    prf_output: String,
    platform: String,
}
#[derive(Deserialize)]
pub struct PasskeyIdReq {
    id: String,
}
#[derive(Deserialize)]
pub struct PasskeyRecoverReq {
    server_url: String,
    challenge: String,
    assertion: crate::engine::passkey::PasskeyAssertion,
    new_password: String,
    device_name: String,
}
#[derive(Deserialize)]
pub struct PasskeyAddDeviceReq {
    server_url: String,
    challenge: String,
    assertion: crate::engine::passkey::PasskeyAssertion,
    device_name: String,
}
#[derive(Deserialize)]
pub struct ChangePasswordReq {
    old_password: String,
    new_password: String,
}
#[derive(Deserialize)]
pub struct DeleteAccountReq {
    password: String,
    /// Why (docs/API.md, DELETE /v1/account), and what the person wrote about it.
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    comment: Option<String>,
}
#[derive(Deserialize)]
pub struct ExportMediaReq {
    path: String,
    dest: String,
}
#[derive(Deserialize)]
pub struct PasswordReq {
    password: String,
}
#[derive(Deserialize)]
pub struct AutoUnlockReq {
    enabled: bool,
    /// Required to turn it on (proof), ignored when turning it off.
    #[serde(default)]
    password: Option<String>,
}
#[derive(Deserialize)]
pub struct ReminderReq {
    name: String,
}
#[derive(Deserialize)]
pub struct EnabledReq {
    enabled: bool,
}
#[derive(Deserialize)]
pub struct DaysReq {
    days: i64,
}
#[derive(Deserialize)]
pub struct ChatFoldersReq {
    /// The whole list, in its order (engine/chat_folders.rs).
    folders: Vec<crate::engine::chat_folders::ChatFolder>,
}
#[derive(Deserialize)]
pub struct NotificationProfilesReq {
    /// The whole list, in its order (engine/notification_profiles.rs).
    profiles: Vec<crate::engine::notification_profiles::NotificationProfile>,
}
#[derive(Deserialize)]
pub struct NotificationProfileActiveReq {
    /// The profile to turn on; null = every profile off.
    #[serde(default)]
    profile_id: Option<String>,
    /// End (ms); past year 33658 = until turned off; -1 = until the end of its schedule. A
    /// float is accepted too (as `DndReq`).
    #[serde(default)]
    until: f64,
}
#[derive(Deserialize)]
pub struct ReadIncognitoReq {
    conversation_id: String,
    on: bool,
}
#[derive(Deserialize)]
pub struct DefaultDisappearingReq {
    /// One of the offered timers (engine/default_timer.rs), 0 = off.
    seconds: i64,
}
#[derive(Deserialize)]
pub struct DndReq {
    /// End (ms); 0 = off; `i64::MAX` (or any value past year 33658) = until turned off. A float
    /// is accepted too: JavaScript numbers cannot carry `i64::MAX` exactly.
    until: f64,
}
#[derive(Deserialize)]
pub struct PhoneReq {
    phone: String,
}
#[derive(Deserialize)]
pub struct PhoneConfirmStartReq {
    phone: String,
    /// The language the app is in, as its code ("ro").
    lang: Option<String>,
}
#[derive(Deserialize)]
pub struct StoryIdReq {
    story_id: String,
}
#[derive(Deserialize)]
pub struct StoryReplyReq {
    story_id: String,
    text: String,
}
#[derive(Deserialize)]
pub struct StoryLikeReq {
    story_id: String,
    liked: bool,
}
#[derive(Deserialize)]
pub struct VerifyPhoneReq {
    phone: String,
    code: String,
}
#[derive(Deserialize)]
pub struct DiscoverableReq {
    discoverable: bool,
}
#[derive(Deserialize)]
pub struct DeviceIdReq {
    device_id: u32,
}
#[derive(Deserialize)]
pub struct NameReq {
    name: String,
}
#[derive(Deserialize)]
pub struct NoticeIdReq {
    id: i64,
}
#[derive(Deserialize)]
pub struct AccountIdReq {
    account_id: String,
}
#[derive(Deserialize)]
pub struct AddByNumberReq {
    number: String,
    name: Option<String>,
}
#[derive(Deserialize)]
pub struct RenameContactReq {
    account_id: String,
    name: Option<String>,
}
#[derive(Deserialize)]
pub struct BotIdReq {
    bot_id: String,
}
#[derive(Deserialize)]
pub struct BotTestReq {
    bot_id: String,
    chat_id: String,
    text: String,
}
#[derive(Deserialize)]
pub struct BotPressReq {
    message_id: String,
    data: String,
}
#[derive(Deserialize)]
pub struct BotFindReq {
    username: String,
}
#[derive(Deserialize)]
pub struct BotCreateReq {
    username: String,
    name: String,
    #[serde(default)]
    about: String,
}
#[derive(Deserialize)]
pub struct BotUpdateReq {
    bot_id: String,
    name: Option<String>,
    about: Option<String>,
    commands: Option<Vec<BotCommand>>,
}
#[derive(Deserialize)]
pub struct BlockReq {
    account_id: String,
    blocked: bool,
}
#[derive(Deserialize)]
pub struct VerifiedReq {
    account_id: String,
    verified: bool,
}
#[derive(Deserialize)]
pub struct PathReq {
    path: String,
}
#[derive(Deserialize)]
pub struct AliasReq {
    alias: String,
    /// The display name of the alias (add_alias, set_alias_name); absent or empty: none.
    #[serde(default)]
    name: Option<String>,
}
#[derive(Deserialize)]
pub struct LinkReq {
    link: String,
}
#[derive(Deserialize)]
pub struct SetPublicReq {
    conversation_id: String,
    /// The public name; null makes the group private again.
    #[serde(default)]
    name: Option<String>,
}
#[derive(Deserialize)]
pub struct PublicNameReq {
    name: String,
}
/// A contact link, and how the interface obtained it (engine/trust.rs): only a code read
/// with the camera can make the contact verified.
#[derive(Deserialize)]
pub struct ContactLinkReq {
    link: String,
    #[serde(default)]
    source: crate::engine::trust::LinkSource,
}
#[derive(Deserialize)]
pub struct SharedContactReq {
    message_id: String,
    account_id: String,
}
#[derive(Deserialize)]
pub struct AccountIdsReq {
    account_ids: Vec<String>,
}
#[derive(Deserialize)]
pub struct ConvReq {
    conversation_id: String,
}
/// Clearing a group for every member: the account password confirms it.
#[derive(Deserialize)]
pub struct ConvPasswordReq {
    conversation_id: String,
    password: String,
}
#[derive(Deserialize)]
pub struct GroupIdReq {
    group_id: String,
}
#[derive(Deserialize)]
pub struct ConvAccountReq {
    conversation_id: String,
    account_id: String,
}
#[derive(Deserialize)]
pub struct PinReq {
    message_id: String,
    /// null unpins.
    #[serde(default)]
    seconds: Option<i64>,
}
#[derive(Deserialize)]
pub struct StarReq {
    message_id: String,
    starred: bool,
}
#[derive(Deserialize)]
pub struct RevealSpoilerReq {
    message_id: String,
}
#[derive(Deserialize)]
pub struct DraftReq {
    conversation_id: String,
    draft: Option<String>,
}
/// What the interface keeps on this device (engine/local_ui.rs).
#[derive(Deserialize)]
pub struct LocalUiGetReq {
    key: String,
}
#[derive(Deserialize)]
pub struct LocalUiSetReq {
    key: String,
    value: Option<String>,
}
#[derive(Deserialize)]
pub struct TranscriptReq {
    message_id: String,
    #[serde(flatten)]
    transcript: Transcript,
}
#[derive(Deserialize)]
pub struct TranslationGetReq {
    message_id: String,
    /// The text of the message, and the language it should be in; none: one picked for this message.
    source: String,
    #[serde(default)]
    to: Option<String>,
}
#[derive(Deserialize)]
pub struct TranslationSetReq {
    message_id: String,
    source: String,
    translation: Translation,
}
/// `schedule_message`: a message as for `send_message`, and when it goes (ms).
#[derive(Deserialize)]
pub struct ScheduleReq {
    #[serde(flatten)]
    message: SendMessageRequest,
    send_at: i64,
}
#[derive(Deserialize)]
pub struct ScheduledIdReq {
    id: String,
}
/// `update_scheduled_message`: what is absent stays.
#[derive(Deserialize)]
pub struct ScheduledUpdateReq {
    id: String,
    #[serde(default)]
    send_at: Option<i64>,
    #[serde(default)]
    text: Option<String>,
}
#[derive(Deserialize)]
pub struct GetMessagesReq {
    conversation_id: String,
    before: Option<i64>,
    limit: Option<i64>,
    /// Only this session's messages (engine/sessions.rs).
    #[serde(default)]
    session_id: Option<String>,
}
#[derive(Deserialize)]
pub struct SessionsEnabledReq {
    conversation_id: String,
    enabled: bool,
}
#[derive(Deserialize)]
pub struct SessionsListReq {
    conversation_id: String,
    #[serde(default)]
    query: Option<String>,
}
#[derive(Deserialize)]
pub struct SessionOpenReq {
    conversation_id: String,
    session_id: String,
}
#[derive(Deserialize)]
pub struct SessionRenameReq {
    session_id: String,
    title: String,
}
#[derive(Deserialize)]
pub struct SessionIdReq {
    session_id: String,
}
#[derive(Deserialize)]
pub struct SessionPinReq {
    session_id: String,
    pinned: bool,
}
#[derive(Deserialize)]
pub struct SessionProposeTitleReq {
    conversation_id: String,
    session_id: String,
    title: String,
}
#[derive(Deserialize)]
pub struct EditReq {
    message_id: String,
    text: String,
    #[serde(default)]
    mentions: Vec<Mention>,
    #[serde(default)]
    everyone: Option<EveryoneMention>,
}
#[derive(Deserialize)]
pub struct DeleteMsgReq {
    message_id: String,
    for_everyone: bool,
}
#[derive(Deserialize)]
pub struct PromptAnswerReq {
    message_id: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    text: Option<String>,
}
#[derive(Deserialize)]
pub struct LiveUpdateReq {
    message_id: String,
    lat: f64,
    lng: f64,
    #[serde(default)]
    accuracy: Option<f64>,
}
#[derive(Deserialize)]
pub struct LiveStopReq {
    message_id: String,
    #[serde(default)]
    keep_last: bool,
}
#[derive(Deserialize)]
pub struct TileReq {
    z: u8,
    x: u32,
    y: u32,
}
#[derive(Deserialize)]
pub struct PollVoteReq {
    message_id: String,
    #[serde(default)]
    options: Vec<String>,
}
#[derive(Deserialize)]
pub struct CloneGroupReq {
    conversation_id: String,
    #[serde(default)]
    name: Option<String>,
}
#[derive(Deserialize)]
pub struct ReactReq {
    message_id: String,
    emoji: Option<String>,
}
#[derive(Deserialize)]
pub struct ForwardReq {
    message_ids: Vec<String>,
    conversation_ids: Vec<String>,
    /// Without sound for the recipients.
    #[serde(default)]
    silent: bool,
}
#[derive(Deserialize)]
pub struct TypingReq {
    conversation_id: String,
    typing: bool,
    /// What we are doing (agents, engine/agent_control.rs).
    #[serde(default)]
    status: Option<String>,
}
#[derive(Deserialize)]
pub struct AgentCommandsReq {
    conversation_id: String,
    #[serde(default)]
    commands: Vec<BotCommand>,
}
#[derive(Deserialize)]
pub struct MessageIdReq {
    message_id: String,
}
#[derive(Deserialize)]
pub struct AttachmentReq {
    message_id: String,
    attachment_id: String,
}
#[derive(Deserialize)]
pub struct AttachmentThumbnailReq {
    message_id: String,
    attachment_id: String,
    thumbnail: String,
}
#[derive(Deserialize)]
pub struct SaveAttachmentReq {
    message_id: String,
    attachment_id: String,
    dest_path: String,
}
#[derive(Deserialize)]
pub struct SearchReq {
    query: String,
    conversation_id: Option<String>,
    limit: Option<i64>,
}
#[derive(Deserialize)]
pub struct MediaReq {
    conversation_id: String,
    kind: String,
    limit: Option<i64>,
}
#[derive(Deserialize)]
pub struct MembersReq {
    conversation_id: String,
    account_ids: Vec<String>,
}
#[derive(Deserialize)]
pub struct MemberReq {
    conversation_id: String,
    account_id: String,
    /// Removal only: also delete everything the member sent to the group, for everyone.
    #[serde(default)]
    delete_messages: bool,
}
#[derive(Deserialize)]
pub struct MemberLabelReq {
    conversation_id: String,
    account_id: String,
    /// Null or empty removes the label.
    #[serde(default)]
    label: Option<String>,
}
#[derive(Deserialize)]
pub struct LabelsRuleReq {
    conversation_id: String,
    admins_only: bool,
}
#[derive(Deserialize)]
pub struct AdminReq {
    conversation_id: String,
    account_id: String,
    admin: bool,
}
#[derive(Deserialize)]
pub struct LinkCreateReq {
    server_url: String,
    device_name: String,
}
#[derive(Deserialize)]
pub struct LinkClaimReq {
    link: String,
    device_name: String,
}
#[derive(Deserialize)]
pub struct LinkApproveReq {
    link: Option<String>,
}
#[derive(Deserialize)]
pub struct UsernameReq {
    username: Option<String>,
}
#[derive(Deserialize)]
pub struct QueryReq {
    query: String,
    #[serde(default)]
    name: Option<String>,
}
#[derive(Deserialize)]
pub struct AnswerLoginReq {
    id: String,
    approve: bool,
}
#[derive(Deserialize)]
pub struct ReportSpamReq {
    account_id: String,
    /// Also block the account (the usual "Report spam and block").
    #[serde(default = "default_true")]
    block: bool,
    /// "spam" | "abuse" | "harassment" | "illegal" | "other".
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    comment: Option<String>,
    /// Also send the last messages of the conversation (only when the user asked for it).
    #[serde(default)]
    include_messages: bool,
}
fn default_true() -> bool {
    true
}
#[derive(Deserialize)]
pub struct PresenceActiveReq {
    active: bool,
    #[serde(default)]
    since: Option<i64>,
}
#[derive(Deserialize)]
pub struct NetworkReq {
    available: bool,
}
#[derive(Deserialize)]
pub struct BackgroundReq {
    background: bool,
}
#[derive(Deserialize)]
pub struct PushTokenReq {
    /// "fcm", "apns_voip" or "" (clears push); also accepted as `kind`.
    #[serde(alias = "kind")]
    provider: String,
    #[serde(default)]
    token: String,
}

/// `{ id }` of an assistant, source, provider connection or connector (engine/assistant).
#[derive(Deserialize)]
pub struct AssistantIdReq {
    id: String,
}

/// `{ policy }` of `set_hidden_close` (engine/sensitive.rs).
#[derive(Deserialize)]
pub struct PolicyReq {
    policy: String,
}

macro_rules! rpc_table {
    ($( $name:ident ( $($req:ident : $ty:ty)? ) -> $ret:ty => |$i:ident| $body:expr ; )*) => {
        /// Names of all commands.
        pub const COMMANDS: &[&str] = &[$(stringify!($name)),*];

        /// Runs a command on the engine thread and returns its JSON result.
        pub async fn dispatch(core: &Core, cmd: &str, req: Value) -> Result<Value> {
            match cmd {
                $(
                    stringify!($name) => {
                        $( let $req: $ty = serde_json::from_value(req.clone())
                            .map_err(|e| CoreError::invalid(format!("{}: {e}", stringify!($name))))?; )?
                        let _ = &req;
                        let out: $ret = core.run(move |$i: Rc<Inner>| async move { $body }).await?;
                        Ok(serde_json::to_value(out)?)
                    }
                )*
                _ => Err(CoreError::invalid(format!("unknown command {cmd}"))),
            }
        }
    };
}

rpc_table! {
    set_username(req: UsernameReq) -> Option<String> => |i| i.set_username(req.username).await;
    find_account(req: QueryReq) -> Option<FoundAccount> => |i| i.find_account(&req.query).await;
    add_contact_by_query(req: QueryReq) -> Contact => |i| i.add_contact_by_query(&req.query, req.name).await;
    list_blocked() -> Vec<Contact> => |i| i.list_blocked();
    get_state() -> AppState => |i| Ok(i.app_state());
    check_server(req: UrlReq) -> ServerInfo => |i| i.check_server(&req.url).await;
    register(req: RegisterReq) -> RegisterResult => |i| i.register_with_passphrase(&req.server_url, &req.password, &req.device_name, req.seed_passphrase.as_deref().unwrap_or_default()).await;
    login(req: LoginReq) -> AccountInfo => |i| i.login(&req.server_url, &req.number, &req.password, &req.device_name, req.totp.as_deref()).await;
    totp_setup() -> Value => |i| i.totp_setup().await;
    totp_enable(req: TotpCodeReq) -> () => |i| i.totp_enable(&req.code).await;
    totp_disable(req: TotpCodeReq) -> () => |i| i.totp_disable(&req.code).await;
    recover(req: RecoverReq) -> AccountInfo => |i| i.recover_with_passphrase(&req.server_url, &req.number, &req.mnemonic, req.seed_passphrase.as_deref().unwrap_or_default(), &req.new_password, &req.device_name).await;
    // Recovery with a passkey (engine/passkey.rs).
    passkey_list() -> crate::engine::passkey::Passkeys => |i| i.passkey_list().await;
    passkey_create_options() -> crate::engine::passkey::PasskeyCreation => |i| i.passkey_create_options().await;
    passkey_add(req: PasskeyAddReq) -> crate::engine::passkey::Passkey => |i| i.passkey_add(&req.password, &req.attestation_object, &req.credential_id, &req.prf_output, &req.platform).await;
    passkey_remove(req: PasskeyIdReq) -> () => |i| i.passkey_remove(&req.id).await;
    passkey_recover_begin(req: UrlReq) -> crate::engine::passkey::PasskeyChallenge => |i| i.passkey_recover_begin(&req.url).await;
    passkey_recover(req: PasskeyRecoverReq) -> AccountInfo => |i| i.passkey_recover(&req.server_url, &req.challenge, req.assertion, &req.new_password, &req.device_name).await;
    passkey_add_device(req: PasskeyAddDeviceReq) -> AccountInfo => |i| i.passkey_add_device(&req.server_url, &req.challenge, req.assertion, &req.device_name).await;
    logout() -> () => |i| i.logout().await;
    get_connection_state() -> ConnState => |i| Ok(i.conn_state.get());
    confirm_mnemonic_saved() -> () => |i| i.confirm_mnemonic_saved();
    link_create(req: LinkCreateReq) -> String => |i| i.link_create(&req.server_url, &req.device_name).await;
    link_claim(req: LinkClaimReq) -> () => |i| i.link_claim(&req.link, &req.device_name).await;
    link_wait() -> AccountInfo => |i| i.link_wait().await;
    link_cancel() -> () => |i| { i.link_cancel(); Ok(()) };
    link_offer() -> String => |i| i.link_offer().await;
    link_offer_wait() -> String => |i| i.link_offer_wait().await;
    link_code() -> Option<String> => |i| Ok(i.link_code());
    link_inspect(req: LinkReq) -> String => |i| i.link_inspect(&req.link).await;
    link_approve(req: LinkApproveReq) -> () => |i| i.link_approve(req.link.as_deref()).await;
    verify_password(req: PasswordReq) -> bool => |i| i.verify_password(&req.password).await;
    unlock(req: PasswordReq) -> () => |i| i.unlock(&req.password).await;
    read_media(req: PathReq) -> String => |i| i.read_media_base64(&req.path).await;
    export_media(req: ExportMediaReq) -> () => |i| i.export_media_file(std::path::Path::new(&req.path), std::path::Path::new(&req.dest)).await;
    protect_local_data(req: PasswordReq) -> () => |i| i.protect_local_data(&req.password).await;
    set_auto_unlock(req: AutoUnlockReq) -> () => |i| i.set_auto_unlock(req.enabled, req.password.as_deref()).await;
    reset_local_data(req: Option<PasswordReq>) -> () => |i| i.reset_local_data_checked(req.as_ref().map(|r| r.password.as_str())).await;
    get_account_details() -> AccountDetails => |i| i.account_details().await;
    change_password(req: ChangePasswordReq) -> () => |i| i.change_password(&req.old_password, &req.new_password).await;
    reveal_mnemonic(req: PasswordReq) -> Vec<String> => |i| i.reveal_mnemonic(&req.password).await;
    delete_account(req: DeleteAccountReq) -> () => |i| i.delete_account_because(&req.password, req.reason.as_deref(), req.comment.as_deref()).await;
    set_privacy(req: PrivacyPatch) -> PrivacySettings => |i| i.set_privacy(req).await;
    get_dnd() -> DndState => |i| Ok(i.get_dnd());
    // `as` saturates: anything past i64::MAX stays "until turned off".
    set_dnd(req: DndReq) -> DndState => |i| i.set_dnd(req.until as i64).await;
    // Call privacy (engine/call_settings.rs).
    get_call_settings() -> crate::engine::CallSettings => |i| Ok(i.get_call_settings());
    set_call_settings(req: crate::engine::CallSettingsPatch) -> crate::engine::CallSettings => |i| i.set_call_settings(req).await;
    // Auto-answer, this device only (engine/auto_answer.rs); changing it needs the password.
    get_auto_answer() -> crate::engine::AutoAnswer => |i| Ok(i.get_auto_answer());
    set_auto_answer(req: crate::engine::AutoAnswerPatch) -> crate::engine::AutoAnswer => |i| i.set_auto_answer(req).await;
    // Open line, this device only (engine/open_line.rs): strangers' calls ring every time. For
    // programs that take calls (crates/dialog-agent); the apps have no switch for it.
    get_open_line() -> crate::engine::OpenLine => |i| Ok(i.get_open_line());
    set_open_line(req: crate::engine::OpenLinePatch) -> crate::engine::OpenLine => |i| i.set_open_line(req).await;
    // Media quality and auto-download rules (engine/media_settings.rs).
    get_media_settings() -> crate::engine::media_settings::MediaSettings => |i| Ok(i.get_media_settings());
    set_media_settings(req: crate::engine::media_settings::MediaSettingsPatch) -> crate::engine::media_settings::MediaSettings => |i| i.set_media_settings(req).await;
    set_network_metered(req: crate::engine::media_settings::MeteredReq) -> crate::engine::media_settings::MediaSettings => |i| i.set_network_metered(req.metered);
    // Media retention period and the media check (engine/retention.rs).
    get_media_retention() -> crate::engine::retention::MediaRetention => |i| Ok(i.get_media_retention());
    set_media_retention(req: DaysReq) -> crate::engine::retention::MediaRetention => |i| i.set_media_retention(req.days).await;
    // Timer of the conversations we start (engine/default_timer.rs).
    get_default_disappearing() -> crate::engine::DefaultDisappearing => |i| Ok(i.get_default_disappearing());
    // When an open hidden account closes by itself (engine/sensitive.rs).
    get_hidden_close() -> crate::engine::sensitive::HiddenClose => |i| Ok(i.get_hidden_close());
    set_hidden_close(req: PolicyReq) -> crate::engine::sensitive::HiddenClose => |i| i.set_hidden_close(&req.policy);
    set_default_disappearing(req: DefaultDisappearingReq) -> crate::engine::DefaultDisappearing => |i| i.set_default_disappearing(req.seconds).await;
    // Nearby mode (engine/nearby.rs): messages straight between phones. The platform reports its
    // links and does what the `nearby_link_send` and `nearby_link_close` events say.
    get_nearby_settings() -> NearbySettings => |i| Ok(i.get_nearby_settings());
    set_nearby_settings(req: NearbySettingsPatch) -> NearbySettings => |i| i.set_nearby_settings(req);
    nearby_link_opened(req: nearby::LinkOpenedReq) -> nearby::LinkAccepted => |i| i.nearby_link_opened(req);
    nearby_link_data(req: nearby::LinkDataReq) -> () => |i| i.nearby_link_data(req);
    nearby_link_closed(req: nearby::LinkIdReq) -> () => |i| i.nearby_link_closed(req);
    get_nearby_peers() -> Vec<nearby::NearbyPeer> => |i| Ok(i.get_nearby_peers());
    // Chat folders (engine/chat_folders.rs).
    get_chat_folders() -> crate::engine::chat_folders::ChatFolders => |i| Ok(i.get_chat_folders());
    set_chat_folders(req: ChatFoldersReq) -> crate::engine::chat_folders::ChatFolders => |i| i.set_chat_folders(req.folders).await;
    // Notification profiles (engine/notification_profiles.rs).
    get_notification_profiles() -> crate::engine::notification_profiles::NotificationProfiles => |i| Ok(i.get_notification_profiles());
    set_notification_profiles(req: NotificationProfilesReq) -> crate::engine::notification_profiles::NotificationProfiles => |i| i.set_notification_profiles(req.profiles).await;
    set_notification_profile_active(req: NotificationProfileActiveReq) -> crate::engine::notification_profiles::NotificationProfiles => |i| i.set_notification_profile_active(req.profile_id, req.until as i64).await;
    // Reading a chat without read receipts (engine/chat_alerts.rs).
    set_read_incognito(req: ReadIncognitoReq) -> () => |i| i.set_read_incognito(&req.conversation_id, req.on);
    storage_usage() -> crate::engine::storage::StorageUsage => |i| i.storage_usage();
    storage_clear(req: crate::engine::storage::StorageClearRequest) -> crate::engine::storage::StorageCleared => |i| i.storage_clear(req).await;
    run_media_check() -> crate::engine::retention::MediaCheck => |i| i.run_media_check().await;
    reminder_shown_at(req: ReminderReq) -> Option<i64> => |i| i.reminder_shown_at(&req.name);
    mark_reminder_shown(req: ReminderReq) -> () => |i| i.mark_reminder_shown(&req.name);
    set_backup_enabled(req: EnabledReq) -> () => |i| i.set_backup_enabled(req.enabled).await;
    request_phone_code(req: PhoneReq) -> () => |i| i.request_phone_code(&req.phone).await;
    verify_phone(req: VerifyPhoneReq) -> () => |i| i.verify_phone(&req.phone, &req.code).await;
    remove_phone() -> () => |i| i.remove_phone().await;
    // Confirming the number by a code sent from it (engine/phone_confirm.rs).
    phone_confirm_available() -> PhoneConfirmInfo => |i| i.phone_confirm_available().await;
    phone_confirm_start(req: PhoneConfirmStartReq) -> PhoneConfirmCode => |i| i.phone_confirm_start(&req.phone, req.lang.as_deref()).await;
    phone_confirm_status() -> PhoneConfirmStatus => |i| i.phone_confirm_status().await;
    phone_confirm_cancel() -> () => |i| i.phone_confirm_cancel().await;
    set_discoverable(req: DiscoverableReq) -> () => |i| i.set_discoverable(req.discoverable).await;
    set_inactive_deletion(req: DaysReq) -> i64 => |i| i.set_inactive_deletion(req.days).await;
    list_devices() -> Vec<DeviceInfo> => |i| i.list_devices().await;
    unlink_device(req: DeviceIdReq) -> () => |i| i.unlink_device(req.device_id).await;
    rename_device(req: NameReq) -> () => |i| i.rename_device(&req.name).await;
    get_profile() -> Profile => |i| i.get_profile();
    set_profile(req: SetProfileRequest) -> Profile => |i| i.set_profile(req).await;
    list_contacts() -> Vec<Contact> => |i| i.list_contacts();
    get_contact(req: AccountIdReq) -> Contact => |i| i.contact_model(&req.account_id);
    add_contact_by_number(req: AddByNumberReq) -> Contact => |i| i.add_contact_by_number(&req.number, req.name).await;
    rename_contact(req: RenameContactReq) -> Contact => |i| i.rename_contact(&req.account_id, req.name);
    set_blocked(req: BlockReq) -> Contact => |i| i.set_blocked(&req.account_id, req.blocked);
    bot_find(req: BotFindReq) -> BotInfo => |i| i.bot_find(&req.username).await;
    bot_open(req: BotIdReq) -> Conversation => |i| i.bot_open(&req.bot_id).await;
    bot_start(req: BotIdReq) -> Conversation => |i| i.bot_start(&req.bot_id).await;
    bot_stop(req: BotIdReq) -> Conversation => |i| i.bot_stop(&req.bot_id).await;
    bot_press(req: BotPressReq) -> () => |i| i.bot_press(&req.message_id, &req.data).await;
    bots_list() -> Vec<OwnedBot> => |i| i.bots_list().await;
    bot_create(req: BotCreateReq) -> BotCreated => |i| i.bot_create(&req.username, &req.name, &req.about).await;
    bot_update(req: BotUpdateReq) -> OwnedBot => |i| i.bot_update(&req.bot_id, req.name, req.about, req.commands).await;
    bot_reset_token(req: BotIdReq) -> String => |i| i.bot_reset_token(&req.bot_id).await;
    bot_delete(req: BotIdReq) -> () => |i| i.bot_delete(&req.bot_id).await;
    bot_subscribers(req: BotIdReq) -> Vec<BotSubscriber> => |i| i.bot_subscribers(&req.bot_id).await;
    bot_send_test(req: BotTestReq) -> () => |i| i.bot_send_test(&req.bot_id, &req.chat_id, &req.text).await;
    import_contacts(req: PathReq) -> ContactImportResult => |i| i.import_contacts(&req.path).await;
    get_my_contact_link() -> String => |i| i.my_contact_link();
    add_contact_from_link(req: ContactLinkReq) -> Contact => |i| i.add_contact_from_link(&req.link, req.source).await;
    add_shared_contact(req: SharedContactReq) -> Contact => |i| i.add_shared_contact(&req.message_id, &req.account_id).await;
    get_username_link() -> Option<UsernameLink> => |i| i.get_username_link().await;
    reset_username_link() -> Option<UsernameLink> => |i| i.reset_username_link().await;
    resolve_username_link(req: LinkReq) -> FoundAccount => |i| i.resolve_username_link(&req.link).await;
    list_aliases() -> AliasList => |i| i.list_aliases().await;
    add_alias(req: AliasReq) -> AliasList => |i| i.add_alias(&req.alias, req.name.as_deref()).await;
    set_alias_name(req: AliasReq) -> AliasList => |i| i.set_alias_name(&req.alias, req.name.as_deref()).await;
    remove_alias(req: AliasReq) -> AliasList => |i| i.remove_alias(&req.alias).await;
    get_alias_link(req: AliasReq) -> UsernameLink => |i| i.alias_link(&req.alias).await;
    get_safety_number(req: AccountIdReq) -> SafetyNumber => |i| i.safety_number(&req.account_id).await;
    set_verified(req: VerifiedReq) -> Contact => |i| i.set_verified(&req.account_id, req.verified);
    watch_presence(req: AccountIdsReq) -> () => |i| { i.watch_presence(req.account_ids); Ok(()) };
    list_conversations() -> Vec<Conversation> => |i| i.list_conversations();
    get_conversation(req: ConvReq) -> Conversation => |i| i.get_conversation(&req.conversation_id);
    open_direct_conversation(req: AccountIdReq) -> Conversation => |i| i.open_direct_conversation(&req.account_id).await;
    open_note_to_self() -> Conversation => |i| i.open_note_to_self().await;
    accept_conversation(req: ConvReq) -> Conversation => |i| i.accept_conversation(&req.conversation_id).await;
    set_conversation_settings(req: ConversationSettingsPatch) -> Conversation => |i| i.set_conversation_settings(req).await;
    set_draft(req: DraftReq) -> () => |i| i.set_draft(&req.conversation_id, req.draft);
    local_ui_get(req: LocalUiGetReq) -> Option<String> => |i| i.local_ui_get(&req.key);
    local_ui_set(req: LocalUiSetReq) -> () => |i| i.local_ui_set(&req.key, req.value.as_deref());
    // The text of a voice message (engine/transcripts.rs); true when it is kept.
    transcript_get(req: MessageIdReq) -> Option<Transcript> => |i| i.transcript(&req.message_id);
    transcript_set(req: TranscriptReq) -> bool => |i| i.set_transcript(&req.message_id, &req.transcript);
    // The translation of a received message, made on this device (engine/translations.rs).
    translation_get(req: TranslationGetReq) -> Option<Translation> => |i| i.translation(&req.message_id, &req.source, req.to.as_deref());
    translation_set(req: TranslationSetReq) -> bool => |i| i.set_translation(&req.message_id, &req.source, req.translation);
    // "For me": here and on our own other devices (engine/wipe.rs).
    delete_conversation(req: ConvReq) -> () => |i| i.clear_conversation_for_me(&req.conversation_id, true);
    clear_conversation(req: ConvReq) -> () => |i| i.clear_conversation_for_me(&req.conversation_id, false);
    clear_group_for_everyone(req: ConvPasswordReq) -> () => |i| {
        i.require_password(&req.password).await?;
        i.clear_group_for_everyone(&req.conversation_id)
    };
    // No password: the app's own "delete for both?" question confirms it (asking for the
    // password at every deleted chat was too much). An older app that still sends one is fine.
    delete_conversation_for_everyone(req: ConvReq) -> () => |i| i.delete_conversation_for_everyone(&req.conversation_id);
    wipe_all_conversations(req: PasswordReq) -> () => |i| {
        i.require_password(&req.password).await?;
        i.wipe_all_conversations()
    };
    get_temporary_mode() -> bool => |i| Ok(i.temporary_mode());
    set_temporary_mode(req: EnabledReq) -> () => |i| i.set_temporary_mode(req.enabled);
    get_messages(req: GetMessagesReq) -> Vec<Message> => |i| i.get_messages_in(&req.conversation_id, req.before, req.limit, req.session_id.as_deref().filter(|s| !s.is_empty()));
    // Sessions in direct conversations (engine/sessions.rs).
    sessions_set_enabled(req: SessionsEnabledReq) -> Conversation => |i| i.sessions_set_enabled(&req.conversation_id, req.enabled);
    sessions_list(req: SessionsListReq) -> Vec<Session> => |i| i.sessions_list(&req.conversation_id, req.query.as_deref());
    session_new(req: ConvReq) -> Conversation => |i| i.session_new(&req.conversation_id);
    session_open(req: SessionOpenReq) -> Conversation => |i| i.session_open(&req.conversation_id, &req.session_id);
    session_rename(req: SessionRenameReq) -> Session => |i| i.session_rename(&req.session_id, &req.title);
    session_pin(req: SessionPinReq) -> Session => |i| i.session_pin(&req.session_id, req.pinned);
    session_delete(req: SessionIdReq) -> Conversation => |i| i.session_delete(&req.session_id);
    session_propose_title(req: SessionProposeTitleReq) -> () => |i| i.session_propose_title(&req.conversation_id, &req.session_id, &req.title);
    send_message(req: SendMessageRequest) -> Message => |i| i.send_message(req).await;
    // Stories (engine/stories.rs).
    stories_supported() -> bool => |i| Ok(i.stories_supported());
    stories_feed() -> StoryFeed => |i| i.stories_feed();
    story_post(req: StoryPostRequest) -> Story => |i| i.story_post(req).await;
    story_retry(req: StoryIdReq) -> Story => |i| i.story_retry(&req.story_id);
    story_delete(req: StoryIdReq) -> () => |i| i.story_delete(&req.story_id);
    story_download(req: StoryIdReq) -> Story => |i| i.story_download(&req.story_id).await;
    story_mark_seen(req: StoryIdReq) -> () => |i| i.story_mark_seen(&req.story_id);
    story_like(req: StoryLikeReq) -> Story => |i| i.story_like(&req.story_id, req.liked);
    story_reply(req: StoryReplyReq) -> Message => |i| i.story_reply(&req.story_id, &req.text).await;
    story_viewers(req: StoryIdReq) -> StoryViewers => |i| i.story_viewers(&req.story_id).await;
    // Scheduled messages, kept and sent from this device (engine/scheduled.rs).
    schedule_message(req: ScheduleReq) -> ScheduledMessage => |i| i.schedule_message(req.message, req.send_at).await;
    list_scheduled_messages(req: ConvReq) -> Vec<ScheduledMessage> => |i| i.list_scheduled_messages(&req.conversation_id);
    update_scheduled_message(req: ScheduledUpdateReq) -> ScheduledMessage => |i| i.update_scheduled_message(&req.id, req.send_at, req.text);
    send_scheduled_now(req: ScheduledIdReq) -> Message => |i| i.send_scheduled_now(&req.id).await;
    delete_scheduled_message(req: ScheduledIdReq) -> () => |i| i.delete_scheduled_message(&req.id);
    // Structured requests (engine/prompts.rs).
    prompt_send(req: PromptSendRequest) -> Message => |i| i.prompt_send(req).await;
    prompt_answer(req: PromptAnswerReq) -> Message => |i| i.prompt_answer(&req.message_id, &req.options, req.text.as_deref());
    prompt_cancel(req: MessageIdReq) -> Message => |i| i.prompt_cancel(&req.message_id);
    // Polls (engine/polls.rs).
    poll_send(req: PollSendRequest) -> Message => |i| i.poll_send(req).await;
    poll_vote(req: PollVoteReq) -> Message => |i| i.poll_vote(&req.message_id, &req.options);
    poll_close(req: MessageIdReq) -> Message => |i| i.poll_close(&req.message_id);
    // Live locations (engine/live_location.rs).
    live_location_start(req: crate::model::LiveLocationStartRequest) -> Message => |i| i.live_location_start(req);
    live_location_update(req: LiveUpdateReq) -> bool => |i| i.live_location_update(&req.message_id, req.lat, req.lng, req.accuracy);
    live_location_stop(req: LiveStopReq) -> Message => |i| i.live_location_stop(&req.message_id, req.keep_last);
    live_locations_active() -> Vec<crate::model::ActiveLiveLocation> => |i| i.live_locations_active();
    // Map tiles through the server (engine/maps.rs); the tile as base64 PNG.
    map_info() -> crate::engine::maps::MapInfo => |i| i.map_info().await;
    map_tile(req: TileReq) -> String => |i| Ok(crate::crypto::b64(&i.map_tile(req.z, req.x, req.y).await?));
    edit_message(req: EditReq) -> Message => |i| i.edit_message_with(&req.message_id, &req.text, &req.mentions, req.everyone.as_ref());
    delete_message(req: DeleteMsgReq) -> () => |i| i.delete_message(&req.message_id, req.for_everyone);
    react(req: ReactReq) -> Message => |i| i.react(&req.message_id, req.emoji);
    pin_message(req: PinReq) -> Message => |i| i.pin_message(&req.message_id, req.seconds);
    set_group_invite(req: SetInviteRequest) -> GroupInfo => |i| i.set_group_invite(req).await;
    set_group_public(req: SetPublicReq) -> GroupInfo => |i| i.set_group_public(&req.conversation_id, req.name).await;
    find_public_group(req: PublicNameReq) -> Option<crate::engine::invites::PublicGroup> => |i| i.find_public_group(&req.name).await;
    preview_group_invite(req: LinkReq) -> InvitePreview => |i| i.preview_group_invite(&req.link).await;
    join_group_by_link(req: LinkReq) -> JoinResult => |i| i.join_group_by_link(&req.link).await;
    cancel_join_request(req: GroupIdReq) -> () => |i| i.cancel_join_request(&req.group_id).await;
    group_join_requests(req: ConvReq) -> Vec<JoinRequest> => |i| i.group_join_requests(&req.conversation_id).await;
    approve_join_request(req: ConvAccountReq) -> GroupInfo => |i| i.approve_join_request(&req.conversation_id, &req.account_id).await;
    reject_join_request(req: ConvAccountReq) -> GroupInfo => |i| i.reject_join_request(&req.conversation_id, &req.account_id).await;
    group_bans(req: ConvReq) -> Vec<crate::engine::group_bans::GroupBan> => |i| i.group_bans(&req.conversation_id).await;
    unban_group_member(req: ConvAccountReq) -> GroupInfo => |i| i.unban_group_member(&req.conversation_id, &req.account_id).await;
    star_message(req: StarReq) -> Message => |i| i.star_message(&req.message_id, req.starred);
    pinned_messages(req: ConvReq) -> Vec<Message> => |i| i.pinned_messages(&req.conversation_id);
    // Uncovers the media of a message behind a spoiler, on this device (engine/spoiler.rs).
    reveal_spoiler(req: RevealSpoilerReq) -> Message => |i| i.reveal_spoiler(&req.message_id);
    starred_messages() -> Vec<Message> => |i| i.starred_messages();
    forward_messages(req: ForwardReq) -> () => |i| i.forward_messages_as(&req.message_ids, &req.conversation_ids, req.silent);
    mark_read(req: ConvReq) -> () => |i| i.mark_read(&req.conversation_id);
    mark_unread(req: ConvReq) -> () => |i| i.mark_unread(&req.conversation_id);
    send_typing(req: TypingReq) -> () => |i| i.send_typing_status(&req.conversation_id, req.typing, req.status.as_deref()).await;
    // Controlling an agent (engine/agent_control.rs).
    agent_stop(req: ConvReq) -> () => |i| i.agent_stop(&req.conversation_id);
    agent_set_commands(req: AgentCommandsReq) -> () => |i| i.agent_set_commands(&req.conversation_id, req.commands);
    call_signal(req: crate::engine::CallSignalRequest) -> () => |i| i.call_signal(req).await;
    record_call(req: crate::engine::RecordCallRequest) -> () => |i| i.record_call(req);
    // The call log of the Calls tab (engine/call_log.rs).
    call_log(req: crate::engine::CallLogRequest) -> Vec<crate::engine::CallLogEntry> => |i| i.call_log(req);
    call_log_unseen() -> crate::engine::CallLogState => |i| i.call_log_unseen();
    call_log_mark_seen() -> crate::engine::CallLogState => |i| i.call_log_mark_seen();
    call_log_delete(req: crate::engine::CallLogDeleteRequest) -> () => |i| i.call_log_delete(req);
    call_log_clear() -> () => |i| i.call_log_clear();
    // The STUN / TURN servers of calls (engine/ice_servers.rs).
    get_ice_servers() -> Value => |i| i.get_ice_servers().await;
    prepare_ice_servers() -> Value => |i| i.prepare_ice_servers().await;
    // Direct file transfers (engine/file_transfers.rs).
    file_transfer_offer(req: crate::engine::file_transfers::TransferOfferRequest) -> crate::engine::file_transfers::TransferOffered => |i| i.file_transfer_offer(req).await;
    file_transfer_signal(req: crate::engine::file_transfers::TransferSignalRequest) -> () => |i| i.file_transfer_signal(req).await;
    file_transfer_status(req: crate::engine::file_transfers::TransferStatusRequest) -> () => |i| i.file_transfer_status(req);
    file_transfer_key(req: crate::engine::file_transfers::TransferIdRequest) -> crate::engine::file_transfers::TransferKey => |i| i.file_transfer_key(req);
    file_transfer_local_set(req: crate::engine::file_transfers::TransferLocalRequest) -> () => |i| i.file_transfer_local_set(req);
    file_transfers_resumable() -> Vec<crate::engine::file_transfers::ResumableTransfer> => |i| i.file_transfers_resumable();
    call_feedback(req: crate::engine::CallFeedbackRequest) -> () => |i| i.send_call_feedback(req).await;
    // Group calls (engine/group_calls.rs).
    group_call_start(req: crate::engine::GroupCallStartRequest) -> crate::engine::GroupCallInfo => |i| i.group_call_start(req).await;
    group_call_join(req: crate::engine::GroupCallJoinRequest) -> crate::engine::GroupCallInfo => |i| i.group_call_join(req).await;
    group_call_leave(req: ConvReq) -> () => |i| i.group_call_leave(&req.conversation_id);
    group_call_decline(req: ConvReq) -> () => |i| i.group_call_decline(&req.conversation_id);
    group_call_heartbeat(req: ConvReq) -> () => |i| i.group_call_heartbeat(&req.conversation_id);
    group_call_state(req: ConvReq) -> Option<crate::engine::GroupCallInfo> => |i| i.group_call_state(&req.conversation_id);
    group_calls_active() -> Vec<crate::engine::GroupCallInfo> => |i| Ok(i.group_calls_active());
    group_call_signal(req: crate::engine::GroupCallSignalRequest) -> () => |i| i.group_call_signal(req).await;
    group_call_recording(req: crate::engine::GroupCallRecordingRequest) -> crate::engine::GroupCallInfo => |i| i.group_call_recording(req).await;
    group_call_sfu(req: ConvReq) -> crate::engine::GroupCallSfuAccess => |i| i.group_call_sfu(&req.conversation_id).await;
    group_call_sfu_join(req: crate::engine::GroupCallSfuJoinRequest) -> crate::engine::GroupCallSfuAnswer => |i| i.group_call_sfu_join(req).await;
    group_call_keys(req: ConvReq) -> Vec<crate::engine::GroupCallKeyEvent> => |i| i.group_call_keys(&req.conversation_id);
    group_call_key_request(req: crate::engine::GroupCallKeyRequest) -> () => |i| i.group_call_key_request(req);
    group_call_sfu_retag(req: ConvReq) -> crate::engine::GroupCallSfuAccess => |i| i.group_call_sfu_retag(&req.conversation_id).await;
    // Scheduled conferences (engine/conferences.rs).
    create_conference(req: crate::engine::conferences::CreateConferenceRequest) -> crate::engine::conferences::Conference => |i| i.create_conference(req).await;
    list_conferences() -> Vec<crate::engine::conferences::Conference> => |i| i.list_conferences();
    get_conference(req: ConvReq) -> Option<crate::engine::conferences::Conference> => |i| i.get_conference(&req.conversation_id);
    cancel_conference(req: ConvReq) -> crate::engine::conferences::Conference => |i| i.cancel_conference(&req.conversation_id).await;
    // Call links (engine/call_links.rs).
    create_call_link(req: crate::engine::call_links::CreateCallLinkRequest) -> crate::engine::call_links::CallLink => |i| i.create_call_link(req).await;
    list_call_links() -> Vec<crate::engine::call_links::CallLink> => |i| i.list_call_links();
    get_call_link(req: ConvReq) -> Option<crate::engine::call_links::CallLink> => |i| i.get_call_link(&req.conversation_id);
    update_call_link(req: crate::engine::call_links::UpdateCallLinkRequest) -> crate::engine::call_links::CallLink => |i| i.update_call_link(req).await;
    reset_call_link(req: ConvReq) -> crate::engine::call_links::CallLink => |i| i.reset_call_link(&req.conversation_id).await;
    set_call_link_on(req: crate::engine::call_links::CallLinkOnRequest) -> crate::engine::call_links::CallLink => |i| i.set_call_link_on(req).await;
    delete_call_link(req: ConvReq) -> () => |i| i.delete_call_link(&req.conversation_id).await;
    // Recordings of conference calls kept on this device (engine/recordings.rs).
    recording_begin(req: crate::engine::recordings::RecordingBeginRequest) -> crate::engine::recordings::Recording => |i| i.recording_begin(req);
    recording_append(req: crate::engine::recordings::RecordingAppendRequest) -> crate::engine::recordings::Recording => |i| i.recording_append(req).await;
    recording_finish(req: crate::engine::recordings::RecordingFinishRequest) -> crate::engine::recordings::Recording => |i| i.recording_finish(req).await;
    recordings_list(req: OptConvReq) -> Vec<crate::engine::recordings::Recording> => |i| i.recordings_list(req.conversation_id.as_deref());
    recording_delete(req: RecordingIdReq) -> () => |i| i.recording_delete(&req.id);
    recording_send(req: RecordingIdReq) -> Message => |i| i.recording_send(&req.id).await;
    recording_export(req: RecordingExportReq) -> () => |i| i.recording_export(&req.id, &req.dest_path).await;
    retry_message(req: MessageIdReq) -> Message => |i| i.retry_message(&req.message_id);
    get_message_info(req: MessageIdReq) -> MessageInfo => |i| i.message_info(&req.message_id);
    get_edit_history(req: MessageIdReq) -> Vec<EditVersion> => |i| i.get_edit_history(&req.message_id);
    open_view_once(req: MessageIdReq) -> Attachment => |i| i.open_view_once(&req.message_id).await;
    view_once_done(req: MessageIdReq) -> () => |i| i.view_once_done(&req.message_id);
    open_view_once_text(req: MessageIdReq) -> crate::engine::view_once::ViewOnceText => |i| i.open_view_once_text(&req.message_id);
    // Screenshot notices (engine/screen_capture.rs).
    report_screen_capture(req: crate::engine::screen_capture::ScreenCaptureRequest) -> bool => |i| i.report_screen_capture(req);
    download_attachment(req: AttachmentReq) -> () => |i| i.download_attachment(&req.message_id, &req.attachment_id).await;
    set_attachment_thumbnail(req: AttachmentThumbnailReq) -> () => |i| i.set_attachment_thumbnail(&req.message_id, &req.attachment_id, req.thumbnail).await;
    save_attachment(req: SaveAttachmentReq) -> () => |i| i.save_attachment(&req.message_id, &req.attachment_id, &req.dest_path).await;
    // Asking our other devices for an attachment this device cannot download (engine/attachment_backfill.rs).
    request_attachment_from_devices(req: crate::engine::attachment_backfill::AttachmentRequestReq) -> () => |i| i.request_attachment_from_devices(req);
    // Local backups to a folder (engine/backup.rs).
    local_backup_settings() -> crate::engine::backup::LocalBackupSettings => |i| i.local_backup_settings();
    local_backup_set_settings(req: crate::engine::backup::LocalBackupSettingsPatch) -> crate::engine::backup::LocalBackupSettings => |i| i.local_backup_set_settings(req);
    local_backup_run() -> crate::engine::backup::LocalBackupResult => |i| i.local_backup_run().await;
    local_backup_inspect(req: crate::engine::backup::BackupPathRequest) -> crate::engine::backup::BackupInfo => |i| i.local_backup_inspect(&req.path);
    local_backup_restore(req: crate::engine::backup::BackupPathRequest) -> crate::engine::backup::RestoreResult => |i| i.local_backup_restore(&req.path).await;
    // The user's export of a conversation (engine/export.rs): the UI writes the transcript.
    export_conversation(req: crate::engine::export::ExportConversationRequest) -> crate::engine::export::ExportResult => |i| i.export_conversation(req).await;
    search_messages(req: SearchReq) -> Vec<Message> => |i| i.search_messages(&req.query, req.conversation_id.as_deref(), req.limit);
    list_media(req: MediaReq) -> Vec<Message> => |i| i.list_media(&req.conversation_id, &req.kind, req.limit);
    create_group(req: CreateGroupRequest) -> Conversation => |i| i.create_group(req).await;
    clone_group(req: CloneGroupReq) -> Conversation => |i| i.clone_group(&req.conversation_id, req.name).await;
    group_for_call(req: CallGroupRequest) -> Conversation => |i| i.group_for_call(req).await;
    get_group_info(req: ConvReq) -> GroupInfo => |i| i.group_info(&req.conversation_id);
    update_group(req: UpdateGroupRequest) -> GroupInfo => |i| i.update_group(req).await;
    add_group_members(req: MembersReq) -> GroupInfo => |i| i.add_group_members(&req.conversation_id, req.account_ids).await;
    remove_group_member(req: MemberReq) -> GroupInfo => |i| i.remove_group_member_with(&req.conversation_id, &req.account_id, req.delete_messages).await;
    // Group admin tools (engine/group_admin.rs).
    set_member_label(req: MemberLabelReq) -> GroupInfo => |i| i.set_member_label(&req.conversation_id, &req.account_id, req.label.as_deref());
    set_labels_admins_only(req: LabelsRuleReq) -> GroupInfo => |i| i.set_labels_admins_only(&req.conversation_id, req.admins_only);
    end_group(req: ConvReq) -> GroupInfo => |i| i.end_group(&req.conversation_id).await;
    delete_ended_group(req: ConvReq) -> () => |i| i.delete_ended_group(&req.conversation_id).await;
    set_group_admin(req: AdminReq) -> GroupInfo => |i| i.set_group_admin(&req.conversation_id, &req.account_id, req.admin).await;
    leave_group(req: ConvReq) -> () => |i| i.leave_group(&req.conversation_id).await;
    set_push_token(req: PushTokenReq) -> () => |i| i.set_push_token(&req.provider, &req.token).await;
    // This account's push tag (pushes carry it as `p`).
    push_tag() -> String => |i| i.push_tag();
    // A push arrived: fetch what waits on the server now.
    push_wake() -> () => |i| { i.push_wake(); Ok(()) };
    // The system says whether there is a network, or that another one took over (engine/net.rs).
    set_network_available(req: NetworkReq) -> () => |i| { i.set_network_available(req.available); Ok(()) };
    // Mobile app went to the background (and is not in a call) or came back (engine/net.rs).
    set_background(req: BackgroundReq) -> () => |i| { i.set_background(req.background); Ok(()) };
    // The user is at this device or away since `since` (presence, engine/net.rs).
    set_presence_active(req: PresenceActiveReq) -> () => |i| { i.set_presence_active(req.active, req.since); Ok(()) };
    // Account security (engine/security.rs).
    device_alerts() -> Vec<NewDeviceAlert> => |i| i.device_alerts();
    dismiss_device_alerts() -> () => |i| i.dismiss_device_alerts();
    phone_moved() -> bool => |i| i.phone_moved();
    dismiss_phone_moved() -> () => |i| i.dismiss_phone_moved();
    login_wait_approval() -> AccountInfo => |i| i.login_wait_approval().await;
    login_cancel_approval() -> () => |i| { i.login_cancel_approval(); Ok(()) };
    list_login_requests() -> Vec<LoginRequestInfo> => |i| i.list_login_requests().await;
    answer_login_request(req: AnswerLoginReq) -> () => |i| i.answer_login_request(&req.id, req.approve).await;
    set_login_approval(req: EnabledReq) -> () => |i| i.set_login_approval(req.enabled).await;
    report_spam(req: ReportSpamReq) -> Contact => |i| i.report_spam(&req.account_id, req.block, req.reason.as_deref(), req.comment.as_deref(), req.include_messages).await;
    // Key transparency (engine/keytrans.rs).
    kt_status() -> KtOverview => |i| i.kt_overview();
    kt_contact_status(req: AccountIdReq) -> KtContactStatus => |i| i.kt_contact_status(&req.account_id).await;
    kt_check_now() -> KtOverview => |i| i.kt_check_now().await;
    kt_dismiss_alerts() -> () => |i| i.kt_dismiss_alerts();
    // Notices from the operator of the server (engine/operator.rs).
    list_notices() -> crate::engine::operator::NoticeList => |i| i.list_notices();
    mark_notices_read() -> Value => |i| i.mark_notices_read();
    delete_notice(req: NoticeIdReq) -> Value => |i| i.delete_notice(req.id);
    download_notice_media(req: NoticeIdReq) -> Notice => |i| i.download_notice_media(req.id).await;
    // Virtual assistant (engine/assistant): local to this device, nothing synced.
    assistant_get_settings() -> AssistantSettings => |i| Ok(i.assistant_get_settings());
    assistant_set_settings(req: AssistantSettings) -> AssistantSettings => |i| i.assistant_set_settings(req);
    assistant_status() -> assistant::AssistantStatus => |i| i.assistant_status();
    assistant_sources_list() -> Vec<AssistantSource> => |i| Ok(i.assistant_sources_list());
    assistant_source_save(req: assistant::SourceSaveRequest) -> AssistantSource => |i| i.assistant_source_save(req);
    assistant_source_delete(req: AssistantIdReq) -> () => |i| i.assistant_source_delete(&req.id);
    assistant_list() -> Vec<Assistant> => |i| Ok(i.assistant_list());
    assistant_save(req: Assistant) -> Assistant => |i| i.assistant_save(req);
    assistant_delete(req: AssistantIdReq) -> () => |i| i.assistant_delete(&req.id);
    assistant_test(req: assistant::AssistantTestRequest) -> assistant::AssistantTestResult => |i| i.assistant_test(req).await;
    assistant_providers_list() -> Vec<ProviderConnection> => |i| Ok(i.assistant_providers_list());
    assistant_provider_test(req: assistant::ProviderTestRequest) -> assistant::ProviderModels => |i| i.assistant_provider_test(req).await;
    assistant_provider_add(req: assistant::ProviderAddRequest) -> ProviderConnection => |i| i.assistant_provider_add(req).await;
    assistant_provider_set_models(req: assistant::ProviderModelsRequest) -> ProviderConnection => |i| i.assistant_provider_set_models(req);
    assistant_provider_remove(req: AssistantIdReq) -> () => |i| i.assistant_provider_remove(&req.id);
    assistant_connectors_list() -> Vec<Connector> => |i| Ok(i.assistant_connectors_list());
    assistant_connector_begin(req: assistant::ConnectorBeginRequest) -> assistant::ConnectorSession => |i| i.assistant_connector_begin(req);
    assistant_connector_status(req: assistant::ConnectorSessionRequest) -> assistant::ConnectorSession => |i| i.assistant_connector_status(&req.session_id);
    assistant_connector_save(req: assistant::ConnectorSaveRequest) -> Connector => |i| i.assistant_connector_save(req);
    assistant_connector_cancel(req: assistant::ConnectorSessionRequest) -> () => |i| i.assistant_connector_cancel(&req.session_id);
    assistant_connector_set_permission(req: assistant::ConnectorPermissionRequest) -> Connector => |i| i.assistant_connector_set_permission(req);
    assistant_connector_remove(req: AssistantIdReq) -> () => |i| i.assistant_connector_remove(&req.id);
    assistant_conversation_state(req: ConvReq) -> AssistantConvState => |i| i.assistant_conversation_state(&req.conversation_id);
    assistant_take_over(req: ConvReq) -> AssistantConvState => |i| i.assistant_take_over(&req.conversation_id);
    assistant_hand_back(req: ConvReq) -> AssistantConvState => |i| i.assistant_hand_back(&req.conversation_id);
    assistant_send_suggestion(req: ConvReq) -> AssistantConvState => |i| i.assistant_send_suggestion(&req.conversation_id).await;
    assistant_approve(req: assistant::ApproveRequest) -> AssistantConvState => |i| i.assistant_approve(req);
}
