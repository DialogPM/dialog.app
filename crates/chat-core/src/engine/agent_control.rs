//! Controlling an AI agent from a direct conversation: the agent shows what it is doing (a
//! `status` on its typing indicator), the person stops it (`DataMessage.stop`), and the agent
//! offers "/" commands (`DataMessage.commands`), stored at the person's side like a bot's.
//!
//! All three are end-to-end encrypted like any message. Apps from before this ignore them: the
//! status is an unknown field of `Content::Typing` (they show ordinary typing), and a stop or a
//! list of commands is a `DataMessage` without content, which they drop.

use rusqlite::params;

use super::send::Job;
use super::Inner;
use crate::content::{AgentCommand, Content, DataMessage, StopRequest};
use crate::error::{CoreError, Result};
use crate::sanitize::clean_display_text;
use crate::util::{is_id, new_id, now_ms};

/// Longest status, in characters.
pub const MAX_STATUS_CHARS: usize = 120;
/// Commands an agent may offer (as for bots).
pub const MAX_COMMANDS: usize = 50;
pub const MAX_COMMAND_CHARS: usize = 32;
pub const MAX_COMMAND_DESCRIPTION_CHARS: usize = 256;

/// A status as it is sent and shown: one line, no control characters, at most 120 characters.
pub fn clean_status(s: &str) -> String {
    clean_display_text(&s.split_whitespace().collect::<Vec<_>>().join(" "), MAX_STATUS_CHARS)
}

fn valid_command(c: &str) -> bool {
    let b = c.as_bytes();
    !b.is_empty() && b.len() <= MAX_COMMAND_CHARS && b[0].is_ascii_lowercase() && b.iter().all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || *x == b'_')
}

/// Commands as they are sent: every one valid, no duplicates, at most 50.
pub fn check_commands(list: &[AgentCommand]) -> Result<Vec<AgentCommand>> {
    if list.len() > MAX_COMMANDS {
        return Err(CoreError::invalid("at most 50 commands"));
    }
    let mut out: Vec<AgentCommand> = Vec::with_capacity(list.len());
    for c in list {
        let command = c.command.trim().trim_start_matches('/');
        if !valid_command(command) {
            return Err(CoreError::invalid(format!("invalid command \"{}\": 1-32 characters a-z, 0-9 and _, starting with a letter", c.command)));
        }
        if out.iter().any(|o| o.command == command) {
            return Err(CoreError::invalid(format!("the command \"{command}\" is listed twice")));
        }
        if c.description.chars().count() > MAX_COMMAND_DESCRIPTION_CHARS {
            return Err(CoreError::invalid("a command's description has at most 256 characters"));
        }
        out.push(AgentCommand { command: command.to_string(), description: clean_display_text(&c.description, MAX_COMMAND_DESCRIPTION_CHARS) });
    }
    Ok(out)
}

/// Commands as they are received: the valid ones, once each, at most 50.
pub fn clean_commands(list: &[AgentCommand]) -> Vec<AgentCommand> {
    let mut out: Vec<AgentCommand> = Vec::new();
    for c in list {
        if out.len() == MAX_COMMANDS {
            break;
        }
        if valid_command(&c.command) && !out.iter().any(|o| o.command == c.command) {
            out.push(AgentCommand { command: c.command.clone(), description: clean_display_text(&c.description, MAX_COMMAND_DESCRIPTION_CHARS) });
        }
    }
    out
}

/// Receive-side limits (receive.rs `limit_incoming`): direct chats only; a stop names a
/// session id or nothing; commands are cleaned.
pub(super) fn limit_control_fields(dm: &mut DataMessage) {
    if dm.group_id.is_some() {
        dm.stop = None;
        dm.commands = None;
        return;
    }
    if let Some(s) = dm.stop.as_mut() {
        s.session = s.session.take().filter(|id| is_id(id));
    }
    if let Some(c) = dm.commands.as_mut() {
        *c = clean_commands(c);
    }
}

impl Inner {
    /// The direct conversation with an ordinary account (not a group, not a Bot API bot):
    /// its peer.
    fn agent_peer(&self, conv_id: &str) -> Result<String> {
        let conv = self.conversation_row(conv_id)?;
        let Some(peer) = conv.peer_account_id.clone() else {
            return Err(CoreError::invalid("only in direct conversations"));
        };
        if self.is_bot(&peer) {
            return Err(CoreError::invalid("not with a Bot API bot"));
        }
        self.check_can_send(&conv)?;
        Ok(peer)
    }

    /// The "/" commands the peer offers in this conversation.
    pub(super) fn agent_commands(&self, conv_id: &str) -> Vec<AgentCommand> {
        let json: Option<String> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT agent_commands_json FROM conversations WHERE id = ?1", [conv_id], |r| r.get(0))
            .ok()
            .flatten();
        json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
    }

    /// Asks the peer (an agent) to stop. Only to the peer: our own devices have nothing to do
    /// with it.
    pub fn agent_stop(&self, conv_id: &str) -> Result<()> {
        let peer = self.agent_peer(conv_id)?;
        let conv = self.conversation_row(conv_id)?;
        let session = self.session_for_local(conv_id);
        let dm = DataMessage {
            id: new_id(),
            sent_at: now_ms(),
            expire_timer: conv.disappearing_seconds,
            stop: Some(StopRequest { session }),
            ..Default::default()
        };
        self.enqueue(&Job::Account { account_id: peer, content: Content::Data(dm) })
    }

    /// Tells the peer which "/" commands we (an agent) offer them; an empty list clears them.
    pub fn agent_set_commands(&self, conv_id: &str, commands: Vec<AgentCommand>) -> Result<()> {
        let commands = check_commands(&commands)?;
        let peer = self.agent_peer(conv_id)?;
        let conv = self.conversation_row(conv_id)?;
        let dm = DataMessage { id: new_id(), sent_at: now_ms(), expire_timer: conv.disappearing_seconds, commands: Some(commands), ..Default::default() };
        self.enqueue(&Job::Account { account_id: peer, content: Content::Data(dm) })
    }

    /// The peer asked us to stop (received; our own messages are never stops).
    pub(super) fn apply_stop(&self, conv_id: &str, sender: &str, stop: &StopRequest, outgoing: bool) -> Result<()> {
        if outgoing || self.conversation_row(conv_id)?.peer_account_id.as_deref() != Some(sender) {
            return Ok(());
        }
        self.emit(
            "stop_requested",
            &serde_json::json!({ "conversation_id": conv_id, "account_id": sender, "session_id": stop.session }),
        );
        Ok(())
    }

    /// The peer's "/" commands (received).
    pub(super) fn apply_agent_commands(&self, conv_id: &str, commands: &[AgentCommand], outgoing: bool) -> Result<()> {
        if outgoing || self.conversation_row(conv_id)?.peer_account_id.is_none() {
            return Ok(());
        }
        if self.agent_commands(conv_id) == commands {
            return Ok(());
        }
        let json = (!commands.is_empty()).then(|| serde_json::to_string(commands)).transpose()?;
        self.db.borrow().conn.execute("UPDATE conversations SET agent_commands_json = ?2 WHERE id = ?1", params![conv_id, json])?;
        self.emit_conversation(conv_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    fn cmd(c: &str, d: &str) -> AgentCommand {
        AgentCommand { command: c.into(), description: d.into() }
    }

    #[test]
    fn statuses_and_commands() {
        assert_eq!(clean_status("  Running\nnpm   test\u{202e} "), "Running npm test");
        assert_eq!(clean_status(&"x".repeat(300)).chars().count(), MAX_STATUS_CHARS);
        assert_eq!(clean_status(""), "");
        assert_eq!(check_commands(&[cmd("/stop", "Stop"), cmd("new", "")]).unwrap(), vec![cmd("stop", "Stop"), cmd("new", "")]);
        for bad in ["", "Stop", "1st", "a-b", &"a".repeat(33)] {
            assert!(check_commands(&[cmd(bad, "")]).is_err(), "{bad}");
        }
        assert!(check_commands(&[cmd("a", ""), cmd("a", "")]).is_err());
        assert!(check_commands(&[cmd("a", &"d".repeat(257))]).is_err());
        assert!(check_commands(&(0..51).map(|i| cmd(&format!("c{i}"), "")).collect::<Vec<_>>()).is_err());
        assert!(check_commands(&[]).unwrap().is_empty(), "an empty list clears them");
        // Received: the valid ones, once.
        assert_eq!(clean_commands(&[cmd("ok", "fine\u{0007}"), cmd("Bad", ""), cmd("ok", "again")]), vec![cmd("ok", "fine")]);
        let mut dm = DataMessage { group_id: Some("g".into()), stop: Some(StopRequest::default()), commands: Some(vec![cmd("a", "")]), ..Default::default() };
        limit_control_fields(&mut dm);
        assert!(dm.stop.is_none() && dm.commands.is_none(), "not in groups");
        let mut dm = DataMessage { stop: Some(StopRequest { session: Some("../x".into()) }), ..Default::default() };
        limit_control_fields(&mut dm);
        assert_eq!(dm.stop, Some(StopRequest { session: None }));
    }

    /// Apps from before this (desktop 0.2.12, mobile 1.0.19) read every new shape: the status
    /// is an unknown field of the typing indicator, a stop and a list of commands are data
    /// messages without a body (which they drop as empty).
    #[test]
    fn older_apps_ignore_agent_control() {
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct OldDataMessage {
            id: String,
            #[serde(default)]
            group_id: Option<String>,
            #[serde(default)]
            body: Option<String>,
            #[serde(default)]
            attachments: Vec<serde_json::Value>,
            #[serde(default)]
            expire_timer: i64,
            sent_at: i64,
        }
        #[derive(Deserialize, Debug)]
        #[serde(tag = "t", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum OldContent {
            Data(OldDataMessage),
            Typing { typing: bool, group_id: Option<String> },
        }
        let decode = |c: &Content| -> (String, OldContent) {
            let plain = String::from_utf8(crate::crypto::unpad(&c.encode()).unwrap().to_vec()).unwrap();
            let old = serde_json::from_str::<OldContent>(&plain).unwrap_or_else(|e| panic!("{plain}: {e}"));
            (plain, old)
        };
        let (wire, old) = decode(&Content::Typing { typing: true, group_id: None, status: Some("Running npm test".into()) });
        assert_eq!(wire, r#"{"t":"typing","typing":true,"group_id":null,"status":"Running npm test"}"#);
        assert!(matches!(old, OldContent::Typing { typing: true, group_id: None }));
        let (wire, _) = decode(&Content::Typing { typing: true, group_id: None, status: None });
        assert_eq!(wire, r#"{"t":"typing","typing":true,"group_id":null}"#, "people's typing is unchanged");
        let sid = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
        let stop = DataMessage { id: "m".into(), sent_at: 7, stop: Some(StopRequest { session: Some(sid.into()) }), ..Default::default() };
        let (wire, old) = decode(&Content::Data(stop));
        assert_eq!(wire, format!(r#"{{"t":"data","id":"m","expire_timer":0,"stop":{{"session":"{sid}"}},"sent_at":7}}"#));
        let OldContent::Data(old) = old else { panic!() };
        assert!(old.body.is_none() && old.attachments.is_empty(), "nothing for an older app to show");
        let commands = DataMessage { id: "m".into(), sent_at: 7, commands: Some(vec![cmd("stop", "Stop the current task")]), ..Default::default() };
        let (wire, old) = decode(&Content::Data(commands));
        assert_eq!(wire, r#"{"t":"data","id":"m","expire_timer":0,"commands":[{"command":"stop","description":"Stop the current task"}],"sent_at":7}"#);
        let OldContent::Data(old) = old else { panic!() };
        assert!(old.body.is_none() && old.attachments.is_empty());
        // And what older apps send decodes here without the new fields.
        let c: Content = serde_json::from_str(r#"{"t":"typing","typing":true,"group_id":null}"#).unwrap();
        assert!(matches!(c, Content::Typing { status: None, .. }));
        let d: DataMessage = serde_json::from_str(r#"{"id":"m","body":"hi","sent_at":7}"#).unwrap();
        assert!(d.stop.is_none() && d.commands.is_none());
    }
}
