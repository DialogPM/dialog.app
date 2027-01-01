//! The STUN / TURN servers of calls, kept until well before their credentials end, so a call
//! does not wait for the server's answer each time.
//!
//! `prepare_ice_servers` reads them ahead of a call (while it rings), `get_ice_servers` when a
//! call starts, is accepted or joined. The server counts call sessions for the operator's daily
//! totals, so a call that did not have to ask is told to it too:
//! - a server that answers with `counted` takes `?count=0` (asked ahead, nothing to count) and
//!   `POST /v1/calls/session` (a call started with a list we had);
//! - an older server counts every request: one asked ahead has already counted the call that
//!   follows it, and a call that uses a kept list asks for a new one next to it.
//!
//! In memory only, for the account and server it was read for, and gone when the account is.

use std::rc::Rc;

use serde_json::{json, Value};

use super::{Inner, Session};
use crate::error::Result;
use crate::util::now_ms;

/// Never kept longer than this, whatever the server says.
const MAX_KEPT_MS: i64 = 12 * 3600 * 1000;

#[derive(Default)]
pub(crate) struct IceServers {
    kept: Option<Kept>,
    /// An older server counted a list asked ahead: the call that uses it is counted already.
    counted_ahead: bool,
}

struct Kept {
    account: String,
    server: String,
    value: Value,
    at: i64,
    /// Half of the time the credentials are good for: a call that starts at the end of it can
    /// still make a new connection for as long again.
    for_ms: i64,
}

impl IceServers {
    /// The list kept for this account on this server, while it is good.
    fn fresh(&self, account: &str, server: &str, now: i64) -> Option<Value> {
        let k = self.kept.as_ref()?;
        // A clock that went back tells nothing about the credentials' age.
        let good = k.account == account && k.server == server && now >= k.at && now - k.at < k.for_ms;
        good.then(|| k.value.clone())
    }

    fn keep(&mut self, account: &str, server: &str, value: &Value, now: i64) {
        let ttl = value.get("ttl").and_then(Value::as_i64).unwrap_or(0);
        let for_ms = ttl.max(0).saturating_mul(500).min(MAX_KEPT_MS);
        self.kept = (for_ms > 0).then(|| Kept { account: account.into(), server: server.into(), value: value.clone(), at: now, for_ms });
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The server counts sessions apart from requests for the list.
fn counts_apart(value: &Value) -> bool {
    value.get("counted").is_some()
}

impl Inner {
    fn kept_ice_servers(&self, s: &Session) -> Option<Value> {
        self.ice_servers.borrow().fresh(&s.account.account_id, &s.api.base, now_ms())
    }

    async fn read_ice_servers(&self, s: &Rc<Session>, path: &str) -> Result<Value> {
        let v = s.api.get::<Value>(path).await?;
        // Not for an account that was signed out meanwhile.
        if self.session().is_ok_and(|now| Rc::ptr_eq(&now, s)) {
            self.ice_servers.borrow_mut().keep(&s.account.account_id, &s.api.base, &v, now_ms());
        }
        Ok(v)
    }

    /// The servers for a call that may follow: nothing is counted. One request at a time, so a
    /// call accepted while it is under way waits for its answer instead of asking again.
    pub async fn prepare_ice_servers(&self) -> Result<Value> {
        let s = self.session()?;
        let _one = self.ice_servers_lock.lock().await;
        if let Some(v) = self.kept_ice_servers(&s) {
            return Ok(v);
        }
        let v = self.read_ice_servers(&s, "/v1/calls/ice?count=0").await?;
        if !counts_apart(&v) {
            self.ice_servers.borrow_mut().counted_ahead = true;
        }
        Ok(v)
    }

    /// The servers for a call that starts now, is accepted or joined.
    pub async fn get_ice_servers(self: &Rc<Self>) -> Result<Value> {
        let s = self.session()?;
        let _one = self.ice_servers_lock.lock().await;
        let counted = std::mem::take(&mut self.ice_servers.borrow_mut().counted_ahead);
        let Some(v) = self.kept_ice_servers(&s) else {
            return self.read_ice_servers(&s, "/v1/calls/ice").await;
        };
        if !counted {
            // The call does not wait for its count, and goes on without it.
            let (me, apart) = (self.clone(), counts_apart(&v));
            crate::platform::rt::spawn_local(async move {
                let r = if apart {
                    s.api.post::<_, Value>("/v1/calls/session", &json!({})).await.map(|_| ())
                } else {
                    me.read_ice_servers(&s, "/v1/calls/ice").await.map(|_| ())
                };
                if let Err(e) = r {
                    log::info!("call session: {e}");
                }
            });
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backup::test_support::{core, sign_in};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn a_list_is_kept_for_half_its_time_and_for_its_account_only() {
        let mut c = IceServers::default();
        let v = json!({"ice_servers": [], "ttl": 3600});
        c.keep("a", "https://s", &v, 1000);
        assert_eq!(c.fresh("a", "https://s", 1000), Some(v.clone()));
        assert_eq!(c.fresh("a", "https://s", 1000 + 1_799_999), Some(v.clone()));
        assert_eq!(c.fresh("a", "https://s", 1000 + 1_800_000), None);
        assert_eq!(c.fresh("a", "https://s", 999), None, "the clock went back");
        assert_eq!(c.fresh("b", "https://s", 1000), None);
        assert_eq!(c.fresh("a", "https://other", 1000), None);
        c.clear();
        assert_eq!(c.fresh("a", "https://s", 1000), None);
        for v in [json!({"ice_servers": []}), json!({"ttl": 0}), json!({"ttl": -5}), json!({"ttl": "60"})] {
            c.keep("a", "s", &v, 0);
            assert_eq!(c.fresh("a", "s", 0), None, "{v}");
        }
        c.keep("a", "s", &json!({"ttl": i64::MAX}), 0);
        assert!(c.fresh("a", "s", MAX_KEPT_MS - 1).is_some() && c.fresh("a", "s", MAX_KEPT_MS).is_none());
    }

    /// A server that notes what it is asked; `new`: it counts sessions apart.
    async fn server(new: bool) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let line = String::from_utf8_lossy(&buf[..n]).split(" HTTP").next().unwrap().to_string();
                let mut v = json!({"ice_servers": [{"urls": ["stun:s"]}], "ttl": 3600});
                if new {
                    v["counted"] = (!line.contains("count=0")).into();
                }
                let v = v.to_string();
                seen.lock().unwrap().push(line);
                sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{v}", v.len()).as_bytes()).await.unwrap();
            }
        });
        (base, asked)
    }

    async fn requests(new: bool) -> Vec<Vec<String>> {
        let (base, asked) = server(new).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        let out = core
            .run(move |i| async move {
                let sign_in = |i: &Rc<Inner>| -> Result<()> {
                    sign_in(i)?;
                    let s = i.session()?;
                    *i.session.borrow_mut() = Some(Rc::new(Session {
                        account: s.account.clone(),
                        api: crate::api::ApiClient::new(&base, Some("t".into())),
                        keys: crate::engine::AccountKeys::derive(&crate::engine::AccountSecret([1; 32]))?,
                        registration_id: 1,
                    }));
                    Ok(())
                };
                let mut steps = Vec::new();
                let taken = async |n: usize| {
                    // What goes out next to the call; then a moment for anything too many.
                    for _ in 0..200 {
                        if asked.lock().unwrap().len() >= n {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                    std::mem::take(&mut *asked.lock().unwrap())
                };
                sign_in(&i)?;
                // A call that rings and is accepted while the list is still on its way.
                let (a, b) = tokio::join!(i.prepare_ice_servers(), i.get_ice_servers());
                assert_eq!(a?["ice_servers"], b?["ice_servers"]);
                steps.push(taken(1).await);
                // The next call, and one that rings without being accepted.
                i.get_ice_servers().await?;
                i.prepare_ice_servers().await?;
                steps.push(taken(1).await);
                // Signed out and in again: nothing is left.
                i.wipe_local("logout")?;
                sign_in(&i)?;
                i.get_ice_servers().await?;
                steps.push(taken(1).await);
                Ok(steps)
            })
            .await
            .unwrap();
        core.shutdown().await;
        out
    }

    #[tokio::test]
    async fn each_call_is_counted_once() {
        let s = |x: &[&str]| x.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let steps = requests(true).await;
        let mut first = steps[0].clone();
        first.sort();
        assert_eq!(first, s(&["GET /v1/calls/ice?count=0", "POST /v1/calls/session"]));
        assert_eq!(steps[1..], [s(&["POST /v1/calls/session"]), s(&["GET /v1/calls/ice"])]);
    }

    /// A server from before `counted` counts every request for the list: one for each call.
    #[tokio::test]
    async fn each_call_is_counted_once_by_an_older_server() {
        let s = |x: &str| vec![x.to_string()];
        assert_eq!(requests(false).await, [s("GET /v1/calls/ice?count=0"), s("GET /v1/calls/ice"), s("GET /v1/calls/ice")]);
    }
}
