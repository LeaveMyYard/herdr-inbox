//! The core rows of the delivery decision table
//! (`tests/fixtures/decisions-core.json`): the real pass, store and transcripts
//! over a scripted `hc` and process table. `hc` is a stand-in by construction:
//! nothing here can reach a core.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use herdr_agent_kit::agent_procs::Pid;
use herdr_agent_kit::agent_procs::fake::FakeProcesses;
use herdr_agent_kit::agent_session::claude::io::ProjectsRoot;
use herdr_agent_kit::herdr_api::ServerId;
use herdr_agent_kit::herdr_api::blocking::Herdr;
use herdr_agent_kit::herdr_api::fake::{FakeHerdr, Reply};
use herdr_agent_kit::plugin_env::LockFile;
use inbox_core::deliver::{MAX_STALE_RETRIES, Mode};
use serde_json::{Value, json};

use crate::claude::Transcripts;
use crate::delivery::run::{BUSY_GRACE, Ctx, Unreadable, deliver_batch};
use crate::delivery::terminal::{Hosted, Seen, Terminals};
use crate::host::core::Machine;
use crate::host::core::hc::{Hc, NO_TERMINAL, Sent, if_word};
use crate::host::core::record::{Other, Record};
use crate::store::candidates::has_candidates;
use crate::store::hosts::{CORE_SERVER, CoreSeat};
use crate::store::liveness::{Stamp, touch};
use crate::store::questions::NewQuestion;
use crate::store::{Question, Store};
use crate::worker::duties::moved::revive_moved;
use crate::worker::duties::retry::retry_round;
use crate::worker::duties::served::CAPS;
use crate::worker::duties::{Memory, Round};

const TABLE: &str = include_str!("../../../../tests/fixtures/decisions-core.json");

/// The older session, which continued into the asker.
const OLDER: &str = "00000001-0000-4000-8000-0000000000a1";
/// The asking session.
const ASKER: &str = "00000002-0000-4000-8000-0000000000a2";
/// The session the asker continued into.
const NEWER: &str = "00000003-0000-4000-8000-0000000000a3";
/// A conversation of its own.
const OTHER: &str = "00000004-0000-4000-8000-0000000000a4";

fn screen(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hc/read-0.1.18")
        .join(format!("{name}.json"));
    let read: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    read["text"].as_str().unwrap().to_owned()
}

/// `hc`, as one row of the table has it.
struct Hc1 {
    world: Value,
    transcript: PathBuf,
    typed: Mutex<Vec<String>>,
    tried: Mutex<usize>,
    reads: Mutex<usize>,
    sent_at: Mutex<Vec<String>>,
    looks: AtomicUsize,
}

impl Hc for Hc1 {
    fn get(&self, address: &str) -> Result<Value, &'static str> {
        let elsewhere = [("t4", 24), ("t5", 25), ("t6", 26)];
        if let Some((_, pid)) = elsewhere.iter().find(|(t, _)| *t == address) {
            return Ok(json!({
                "address": address, "state": "live", "status": "idle",
                "foreground": {"pid": pid, "name": "claude", "argv": ["claude"], "cwd": "/r"},
            }));
        }
        assert_eq!(address, "t3");
        match self.world["hc"].as_str().unwrap() {
            "gone" => return Err(NO_TERMINAL),
            "down" => return Err("no core is running"),
            _ => {}
        }
        let mut status = self.world["status"].clone();
        if self.looks.fetch_add(1, Ordering::Relaxed) > 0 && self.world["at_send"] == "started" {
            status = json!("working"); // a turn began after the first look
        }
        let (pid, name, argv) = match self.world["foreground"].as_str().unwrap() {
            "claude" => (20, "claude", vec!["claude"]),
            "shell" => (19, "zsh", vec!["zsh"]),
            "tool" => (21, "cargo", vec!["cargo", "test"]),
            "nested" => (22, "claude", vec!["claude", "-p"]),
            other => panic!("{other}"),
        };
        let state = match self.world["hc"].as_str().unwrap() {
            "finished" => "finished",
            _ => "live",
        };
        Ok(json!({
            "address": "t3", "state": state, "status": status,
            "foreground": {"pid": pid, "name": name, "argv": argv, "cwd": "/r"},
        }))
    }

    fn screen(&self, address: &str) -> Result<String, &'static str> {
        assert_eq!(address, "t3");
        let mut reads = self.reads.lock().unwrap();
        *reads += 1;
        // the panel, the box, then the last read before the send
        if *reads > 2 && self.world["at_send"] == "draft" {
            return Ok(screen("draft"));
        }
        self.world["screen"]
            .as_str()
            .map(screen)
            .ok_or("hc read failed")
    }

    fn list(&self) -> Vec<String> {
        let elsewhere = self.world["elsewhere"].as_str().unwrap_or_default();
        let others = elsewhere.split(',').filter(|t| !t.is_empty());
        std::iter::once("t3")
            .chain(others)
            .map(str::to_owned)
            .collect()
    }

    fn send(&self, address: &str, text: &str, status: &str) -> Sent {
        assert_eq!(address, "t3");
        *self.tried.lock().unwrap() += 1;
        // `hc send --if <word>` as the real one takes it: the word, or a plain send
        let word = if_word(status);
        self.sent_at
            .lock()
            .unwrap()
            .push(word.unwrap_or("plain").to_owned());
        match self.world["at_send"].as_str() {
            Some("blocked") => return Sent::Blocked,
            Some("not_idle") => return Sent::NotIdle,
            Some("gone") => return Sent::Gone,
            _ => {}
        }
        // the terminal's status now, as the last `get` gave it: `hc` refuses a
        // send whose `--if` word is not it
        let started = self.world["at_send"] == "started" && self.looks.load(Ordering::Relaxed) > 1;
        let now = if started {
            "working"
        } else {
            self.world["status"].as_str().unwrap_or("None")
        };
        if word.is_some_and(|w| w != now) {
            return Sent::NotIdle;
        }
        self.typed.lock().unwrap().push(text.to_owned());
        if self.world["lands"] == true {
            let line = json!({"type": "user", "sessionId": ASKER, "timestamp": "2099-01-01T00:00:00+00:00",
                              "message": {"role": "user", "content": text}});
            let old = fs::read_to_string(&self.transcript).unwrap_or_default();
            fs::write(&self.transcript, format!("{old}{line}\n")).unwrap();
        }
        Sent::Typed
    }
}

struct Machine1 {
    world: Value,
    /// Looks so far: the row's `other_conversation` turns up on the second.
    looks: Mutex<usize>,
}

impl Machine for Machine1 {
    type Table = FakeProcesses;
    fn table(&self) -> FakeProcesses {
        let mut t = FakeProcesses::default();
        t.insert(19, 1, "zsh", "s19", &["zsh"]);
        t.insert(20, 19, "claude", "s20", &["claude"]);
        t.insert(21, 20, "cargo", "s21", &["cargo", "test"]);
        t.insert(22, 20, "claude", "s22", &["claude", "-p"]);
        t.insert(23, 1, "claude", "s23", &["claude"]);
        t.insert(24, 1, "claude", "s24", &["claude"]);
        t.insert(25, 1, "claude", "s25", &["claude"]);
        t.insert(26, 1, "claude", "s26", &["claude"]);
        t
    }
    fn parent(&self) -> Pid {
        1
    }
    fn recorded_session(&self, pid: Pid, _: &str) -> Record {
        match pid {
            24 | 25 => return Record::Names(ASKER.into()),
            26 => return Record::Names(OTHER.into()),
            _ => {}
        }
        let mut looks = self.looks.lock().unwrap();
        *looks += 1;
        if *looks > 1 && self.world["at_send"] == "other_conversation" {
            return Record::Names(OTHER.into());
        }
        match self.world["record"].as_str().unwrap() {
            "asker" => Record::Names(ASKER.into()),
            "older" => Record::Names(OLDER.into()),
            "newer" => Record::Names(NEWER.into()),
            "other" => Record::Names(OTHER.into()),
            "missing" => Record::Missing,
            "unusable" => Record::Unusable,
            other => panic!("{other}"),
        }
    }
    fn other_records(&self, _: Pid) -> Vec<Other> {
        if self.world["twin"] == true {
            vec![Other::Runs(23, "s23".into(), ASKER.into())]
        } else {
            Vec::new()
        }
    }
    fn live(&self, _: &str) -> String {
        panic!("a terminal's conversation is never followed")
    }
    fn pane_foreground(&self, _: &str) -> Option<Vec<Pid>> {
        None
    }
}

/// A row's world on disk: the database, the transcripts, the core row.
struct World {
    dir: tempfile::TempDir,
    store: Store,
    files: Transcripts,
    herdr: Herdr,
    id: i64,
}

fn transcript(dir: &Path, session: &str) -> PathBuf {
    dir.join("projects/-r").join(format!("{session}.jsonl"))
}

impl World {
    fn new(row_world: &Value) -> World {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("projects/-r")).unwrap();
        let line = |s: &str| format!("{}\n", json!({"type": "user", "sessionId": s}));
        for s in [OLDER, ASKER, NEWER, OTHER] {
            fs::write(transcript(dir.path(), s), line(s)).unwrap();
        }
        let link = |from: &str, to: &str| {
            let at = "2020-01-01T00:00:00+00:00";
            let l = json!({"type": "continued-in", "sessionId": from, "continuedInSessionId": to, "timestamp": at});
            let path = transcript(dir.path(), from);
            let old = fs::read_to_string(&path).unwrap();
            fs::write(path, format!("{old}{l}\n")).unwrap();
        };
        link(OLDER, ASKER);
        link(ASKER, NEWER);
        let store =
            Store::open_migrating(&dir.path().join("inbox.db"), Duration::from_secs(5)).unwrap();
        let q = store
            .insert(&NewQuestion {
                session_id: Some(ASKER),
                cwd: Some("/r"),
                question: "Merge it?",
                ..NewQuestion::default()
            })
            .unwrap();
        store
            .db()
            .execute(
                "UPDATE question_ext SET herdr_server = ? WHERE id = ?",
                (CORE_SERVER, q.id),
            )
            .unwrap();
        let seat = CoreSeat {
            terminal: "t3".into(),
            machine: None,
        };
        store.set_question_host(q.id, &seat).unwrap();
        store.set_answer(q.id, "yes", None).unwrap();
        let world = World {
            files: Transcripts::new(Some(ProjectsRoot::new(dir.path().join("projects")))),
            herdr: Herdr::new(ServerId::new(dir.path().join("no-herdr.sock")))
                .with_bin("/nonexistent/herdr-cli"),
            store,
            id: q.id,
            dir,
        };
        world.prepare(row_world);
        world
    }

    /// The row's stored state before the pass.
    fn prepare(&self, w: &Value) {
        let db = self.store.db();
        if let Some(secs) = w["answered_ago"].as_u64().filter(|s| *s > 0) {
            let at = crate::clock::now_minus(Duration::from_secs(secs));
            db.execute(
                "UPDATE questions SET answered_at = ? WHERE id = ?",
                (at, self.id),
            )
            .unwrap();
        }
        if let Some(secs) = w["pending_for"].as_i64() {
            let since = crate::clock::now_minus(Duration::from_secs(secs as u64));
            // the wait the clock belongs to: the busy grace's unless the row says
            let reason = w["pending_reason"]
                .as_str()
                .unwrap_or("busy: the agent is working");
            let error = format!("pending: {reason}");
            db.execute(
                "UPDATE questions SET delivery_error = ? WHERE id = ?",
                (error, self.id),
            )
            .unwrap();
            db.execute(
                "UPDATE question_ext SET pending_since = ? WHERE id = ?",
                (since, self.id),
            )
            .unwrap();
        }
        let db_path = self.dir.path().join("inbox.db");
        if w["hook_live"] == true {
            touch(&db_path, ASKER, Stamp::HookSeen, SystemTime::now());
        }
        if w["watched"] == true {
            touch(&db_path, ASKER, Stamp::WatchSeen, SystemTime::now());
        }
        if w["landed_before"] == true {
            let q = self.question();
            let text = crate::delivery::messages::delivery_messages(&[
                crate::delivery::segments::answered(&q),
            ])
            .remove(0)
            .text;
            let line = json!({"type": "user", "sessionId": ASKER, "timestamp": "2099-01-01T00:00:00+00:00",
                              "message": {"role": "user", "content": text}});
            let path = transcript(self.dir.path(), ASKER);
            let old = fs::read_to_string(&path).unwrap();
            fs::write(path, format!("{old}{line}\n")).unwrap();
        }
    }

    fn question(&self) -> Question {
        self.store.get(self.id).unwrap().unwrap()
    }

    fn hosted(&self, w: &Value) -> Hosted<Hc1, Machine1> {
        Hosted {
            hc: Hc1 {
                world: w.clone(),
                transcript: transcript(self.dir.path(), self.typed_into(w)),
                typed: Mutex::default(),
                tried: Mutex::default(),
                reads: Mutex::default(),
                sent_at: Mutex::default(),
                looks: AtomicUsize::new(0),
            },
            machine: Machine1 {
                world: w.clone(),
                looks: Mutex::new(0),
            },
        }
    }

    fn typed_into(&self, w: &Value) -> &'static str {
        match w["record"].as_str().unwrap() {
            "newer" => NEWER,
            _ => ASKER,
        }
    }

    fn pass(&self, core: &dyn Terminals, mode: Mode) {
        let mut notify = |_: &str, _: &str| {};
        let mut unreadable = Unreadable::after(Duration::ZERO);
        let mut ctx = self.ctx(core, &mut notify, &mut unreadable);
        deliver_batch(&mut ctx, &[self.question()], mode, None).unwrap();
    }

    fn ctx<'a>(
        &'a self,
        core: &'a dyn Terminals,
        notify: &'a mut dyn FnMut(&str, &str),
        unreadable: &'a mut Unreadable,
    ) -> Ctx<'a> {
        Ctx {
            store: &self.store,
            herdr: &self.herdr,
            core,
            files: &self.files,
            state_dir: self.dir.path(),
            notify,
            unreadable,
            verify_wait: Duration::from_millis(50),
        }
    }

    /// The row as the table says it: what a reader of the database sees.
    fn state(&self) -> Value {
        let q = self.question();
        let attempts: i64 = self
            .store
            .db()
            .query_row(
                "SELECT delivery_attempts FROM questions WHERE id = ?",
                [self.id],
                |r| r.get(0),
            )
            .unwrap();
        let error = q.delivery_error.clone().unwrap_or_default();
        if let Some(reason) = error.strip_prefix("pending: ") {
            return json!({"state": "pending", "reason": reason, "attempts": attempts});
        }
        if q.delivered_at.is_some() {
            let verified: Option<String> = self
                .store
                .db()
                .query_row(
                    "SELECT verified_at FROM question_ext WHERE id = ?",
                    [self.id],
                    |r| r.get(0),
                )
                .unwrap();
            return json!({"state": "delivered", "verified": verified.is_some(),
                          "acknowledged": q.acknowledged_at.is_some(), "attempts": attempts});
        }
        json!({"state": "failed", "error": error, "attempts": attempts})
    }
}

fn rows() -> Vec<Value> {
    let table: Value = serde_json::from_str(TABLE).unwrap();
    table["rows"].as_array().unwrap().clone()
}

fn mode_of(row: &Value) -> Mode {
    Mode {
        retry: row["mode"]["retry"] == true,
        force: row["mode"]["force"] == true,
        verify_later: false,
    }
}

#[test]
fn every_core_row_of_the_decision_table_holds() {
    let mut wrong = BTreeMap::new();
    for row in rows() {
        let w = &row["world"];
        let world = World::new(w);
        let lock = (w["watched"] == true).then(|| {
            let dir = world.dir.path().join("rewake");
            fs::create_dir_all(&dir).unwrap();
            LockFile::new(dir.join(format!("{ASKER}.lock")))
                .try_exclusive()
                .unwrap()
                .unwrap()
        });
        let hosted = world.hosted(w);
        world.pass(&hosted, mode_of(&row));
        drop(lock);
        let got = json!({
            "after": world.state(),
            "typed": hosted.hc.typed.lock().unwrap().len(),
            "tried": *hosted.hc.tried.lock().unwrap(),
        });
        let want = json!({"after": row["after"], "typed": row["typed"], "tried": row["tried"]});
        if got != want {
            wrong.insert(row["name"].as_str().unwrap().to_owned(), (want, got));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_table_covers_what_the_plan_names() {
    let names: Vec<String> = rows()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .collect();
    for name in [
        "draft",
        "blocked",
        "idle",
        "working-within-grace",
        "working-past-grace",
        "terminal-gone",
        "resumed-older-conversation",
    ] {
        assert!(names.iter().any(|n| n == name), "{name}");
    }
}

#[test]
fn a_typed_answer_is_typed_once_however_many_passes_follow() {
    let w = rows().remove(0)["world"].clone();
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    for _ in 0..3 {
        world.pass(&hosted, Mode::default());
    }
    let mut notify = |_: &str, _: &str| {};
    let mut unreadable = Unreadable::after(Duration::ZERO);
    let mut ctx = world.ctx(&hosted, &mut notify, &mut unreadable);
    let mut round = Round {
        ctx: &mut ctx,
        server: CORE_SERVER,
    };
    assert_eq!(retry_round(&mut round).unwrap(), 0);
    assert_eq!(hosted.hc.typed.lock().unwrap().len(), 1);
}

#[test]
fn a_gone_terminal_runs_out_of_tries_and_is_marked_gone() {
    let w = rows()
        .into_iter()
        .find(|r| r["name"] == "terminal-gone")
        .unwrap()["world"]
        .clone();
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world
        .store
        .db()
        .execute_batch("UPDATE questions SET answered_at = '2020-01-01T00:00:00+00:00'")
        .unwrap();
    let mut notify = |_: &str, _: &str| {};
    let mut unreadable = Unreadable::after(Duration::ZERO);
    let mut ctx = world.ctx(&hosted, &mut notify, &mut unreadable);
    let mut round = Round {
        ctx: &mut ctx,
        server: CORE_SERVER,
    };
    for _ in 0..MAX_STALE_RETRIES + 2 {
        retry_round(&mut round).unwrap();
    }
    assert_eq!(retry_round(&mut round).unwrap(), 0);
    let error = world.question().delivery_error.unwrap();
    assert!(error.starts_with("agent gone: "), "{error}");
}

#[test]
fn a_herdr_worker_never_lists_a_core_row() {
    let w = rows().remove(0)["world"].clone();
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world
        .store
        .db()
        .execute_batch("UPDATE questions SET answered_at = '2020-01-01T00:00:00+00:00'")
        .unwrap();
    let mut notify = |_: &str, _: &str| {};
    let mut unreadable = Unreadable::after(Duration::ZERO);
    let mut ctx = world.ctx(&hosted, &mut notify, &mut unreadable);
    let mut round = Round {
        ctx: &mut ctx,
        server: "/srv/herdr.sock",
    };
    assert_eq!(retry_round(&mut round).unwrap(), 0);
    assert_eq!(*hosted.hc.tried.lock().unwrap(), 0);
    round.server = CORE_SERVER;
    assert_eq!(retry_round(&mut round).unwrap(), 0);
    assert_eq!(hosted.hc.typed.lock().unwrap().len(), 1);
}

#[test]
fn another_machines_terminal_is_left_untouched() {
    let w = rows().remove(0)["world"].clone();
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world
        .store
        .db()
        .execute_batch("UPDATE question_host SET machine = 'vps'")
        .unwrap();
    world
        .store
        .db()
        .execute_batch("UPDATE questions SET answered_at = '2020-01-01T00:00:00+00:00'")
        .unwrap();
    world.pass(&hosted, Mode::default());
    assert_eq!(*hosted.hc.tried.lock().unwrap(), 0);
    assert_eq!(world.question().delivery_error, None);
    assert_eq!(world.store.undelivered_core(&[]).unwrap().len(), 0);
    world
        .store
        .db()
        .execute_batch("UPDATE question_host SET machine = NULL")
        .unwrap();
    assert_eq!(
        world.store.undelivered_core(&[]).unwrap().len(),
        1,
        "aged past the grace"
    );
}

/// herdr lists the asker in a pane. A core row is not moved there: no worker
/// would serve it, its server being the core's. A hook there still carries it.
#[test]
fn a_core_row_is_never_moved_into_a_pane() {
    let row = rows()
        .into_iter()
        .find(|r| r["name"] == "terminal-gone")
        .unwrap();
    let w = &row["world"];
    let mut world = World::new(w);
    let fake = FakeHerdr::start();
    let agent = json!({"pane_id": "w1:p9", "tab_id": "w1:t9", "agent": "claude", "agent_status": "idle",
                       "agent_session": {"kind": "id", "value": ASKER}});
    fake.on("agent.list", Reply::Result(json!({"agents": [agent]})));
    world.herdr = fake.blocking_client().with_bin("/nonexistent/herdr-cli");
    let hosted = world.hosted(w);
    world.pass(&hosted, mode_of(&row));
    assert_eq!(world.question().pane_id, None);
    assert_eq!(world.state(), row["after"]);
}

/// herdr's stuck notice is a herdr worker's: a row of no server shows on the
/// core worker's tick too, and it must not use up that row's one notice.
#[test]
fn the_core_worker_raises_no_stuck_notice() {
    let w = rows().remove(0)["world"].clone();
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world
        .store
        .db()
        .execute_batch(
            "INSERT INTO questions (id, created_at, pane_id, session_id, question, norm, status, answer, \
             answered_at, delivery_error, delivery_attempts) VALUES (50, '2020-01-01T00:00:00+00:00', 'w1:p1', \
             'x', 'q', 'q', 'answered', 'a', '2020-01-01T00:00:00+00:00', 'no live agent in pane w1:p1', 10); \
             INSERT INTO question_ext (id, group_id) VALUES (50, 50);",
        )
        .unwrap();
    let notes = Mutex::new(0);
    let mut notify = |_: &str, _: &str| *notes.lock().unwrap() += 1;
    let mut unreadable = Unreadable::after(Duration::ZERO);
    let mut ctx = world.ctx(&hosted, &mut notify, &mut unreadable);
    let mut round = Round {
        ctx: &mut ctx,
        server: CORE_SERVER,
    };
    retry_round(&mut round).unwrap();
    assert_eq!(*notes.lock().unwrap(), 0);
    round.server = "/srv/herdr.sock";
    retry_round(&mut round).unwrap();
    assert_eq!(
        *notes.lock().unwrap(),
        1,
        "still the herdr worker's to raise"
    );
}

fn world_of(name: &str) -> (Value, World) {
    let row = rows().into_iter().find(|r| r["name"] == name).unwrap();
    let world = World::new(&row["world"]);
    (row, world)
}

#[test]
fn a_moved_row_takes_its_new_terminal_and_is_typed_there_once_proved() {
    let (row, world) = world_of("moved-to-another-terminal");
    let hosted = world.hosted(&row["world"]);
    world.pass(&hosted, mode_of(&row));
    let seat = world.store.core_seat(world.id).unwrap().unwrap();
    assert_eq!(seat.terminal, "t4");
    assert_eq!(world.question().pane_id, None);
}

#[test]
fn a_gone_core_row_stays_a_candidate_of_its_hook() {
    let (_, world) = world_of("terminal-gone");
    world.store.mark_agent_gone(world.id, "t3").unwrap();
    let db = world.dir.path().join("inbox.db");
    assert!(has_candidates(&db, ASKER, &world.files));
    let rows = world.store.hook_candidates(ASKER, 2, &world.files).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn a_gone_pane_row_does_not() {
    let (_, world) = world_of("terminal-gone");
    world
        .store
        .db()
        .execute_batch("DELETE FROM question_host")
        .unwrap();
    world.store.mark_agent_gone(world.id, "w1:p1").unwrap();
    let db = world.dir.path().join("inbox.db");
    assert!(!has_candidates(&db, ASKER, &world.files));
}

#[test]
fn a_gone_row_comes_back_when_its_conversation_is_found() {
    let (row, world) = world_of("moved-to-another-terminal");
    world.store.mark_agent_gone(world.id, "t3").unwrap();
    let hosted = world.hosted(&row["world"]);
    let mut notify = |_: &str, _: &str| {};
    let mut unreadable = Unreadable::after(Duration::ZERO);
    let mut ctx = world.ctx(&hosted, &mut notify, &mut unreadable);
    let mut round = Round {
        ctx: &mut ctx,
        server: CORE_SERVER,
    };
    revive_moved(&mut round, &mut Memory::default()).unwrap();
    assert_eq!(
        world.store.core_seat(world.id).unwrap().unwrap().terminal,
        "t4"
    );
    let error = world.question().delivery_error.unwrap();
    assert!(error.starts_with("pending: moved"), "{error}");
}

#[test]
fn a_stranded_row_shows_as_undelivered_and_stops_costing_hc_runs() {
    let (row, world) = world_of("stranded-at-error");
    let hosted = world.hosted(&row["world"]);
    world.pass(&hosted, mode_of(&row));
    let shown = world.store.failed_deliveries().unwrap();
    assert_eq!(shown.len(), 1, "the popup and the feed list it");
    let listed = world.store.undelivered_core(&CAPS).unwrap();
    assert!(listed.is_empty(), "no worker retries it");
    let db = world.dir.path().join("inbox.db");
    assert!(has_candidates(&db, ASKER, &world.files), "a hook still can");
}

#[test]
fn a_session_of_another_config_directory_is_read_there() {
    let w = rows().remove(0)["world"].clone();
    let world = World::new(&w);
    let other = world.dir.path().join("elsewhere");
    let terminals = Hosted {
        hc: world.hosted(&w).hc,
        machine: Elsewhere(other.clone()),
    };
    assert!(matches!(terminals.see("t3", &[]), Seen::Unread(_)));
    let Seen::Here(seated) = terminals.see("t3", std::slice::from_ref(&other)) else {
        panic!("not read in that directory");
    };
    assert_eq!(seated.config.as_ref(), Some(&other));
    assert_eq!(seated.agent.session.as_deref(), Some(ASKER));
}

/// A machine whose Claude keeps its records in one other directory.
struct Elsewhere(PathBuf);

impl Machine for Elsewhere {
    type Table = FakeProcesses;
    fn table(&self) -> FakeProcesses {
        let mut t = FakeProcesses::default();
        t.insert(19, 1, "zsh", "s19", &["zsh"]);
        t.insert(20, 19, "claude", "s20", &["claude"]);
        t
    }
    fn parent(&self) -> Pid {
        1
    }
    fn recorded_session(&self, _: Pid, _: &str) -> Record {
        Record::Missing
    }
    fn recorded_in(&self, config: &Path, _: Pid, _: &str) -> Record {
        assert_eq!(config, self.0);
        Record::Names(ASKER.into())
    }
    fn other_records(&self, _: Pid) -> Vec<Other> {
        Vec::new()
    }
    fn live(&self, _: &str) -> String {
        panic!("never followed")
    }
    fn pane_foreground(&self, _: &str) -> Option<Vec<Pid>> {
        None
    }
}

#[test]
fn a_turn_seen_on_the_last_look_goes_back_to_if_idle() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("done");
    w["at_send"] = json!("started");
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world.pass(&hosted, Mode::default());
    // the decision saw `done` and gave no grace: `--if working` would type into
    // the turn that just began
    assert_eq!(*hosted.hc.sent_at.lock().unwrap(), ["idle"]);
    assert!(hosted.hc.typed.lock().unwrap().is_empty());
    assert_eq!(
        world.question().delivery_error.unwrap(),
        "pending: waiting: the terminal reports working, and hc types only at idle"
    );
}

/// The review of #146 round 2, L1: a long working stretch, then one bad read.
#[test]
fn one_unreadable_pass_after_a_long_working_stretch_does_not_strand() {
    let (row, world) = world_of("working-is-not-stranded");
    let hosted = world.hosted(&row["world"]);
    world.pass(&hosted, mode_of(&row));
    assert_eq!(
        world.store.pending_since(world.id).unwrap(),
        None,
        "a readable pass stops the clock"
    );
    let mut unread = row["world"].clone();
    unread["record"] = json!("missing");
    let hosted = world.hosted(&unread);
    world.pass(&hosted, mode_of(&row));
    let error = world.question().delivery_error.unwrap();
    assert!(
        error.starts_with("pending: waiting: cannot read"),
        "{error}"
    );
    assert!(
        world.store.pending_since(world.id).unwrap().is_some(),
        "its own clock starts"
    );
}

/// The wait that strands is one that ran on, pass after pass.
#[test]
fn a_wait_strands_only_when_it_ran_on_for_the_bound() {
    let (row, world) = world_of("stranded-unread");
    world
        .store
        .db()
        .execute_batch("UPDATE question_ext SET pending_since = NULL")
        .unwrap();
    let hosted = world.hosted(&row["world"]);
    world.pass(&hosted, mode_of(&row));
    let error = world.question().delivery_error.unwrap();
    assert!(
        error.starts_with("pending: "),
        "the first pass of a wait: {error}"
    );
}

/// A pass of the same wait keeps the clock it started with.
#[test]
fn a_wait_keeps_its_clock_from_pass_to_pass() {
    let (row, world) = world_of("stranded-unread");
    let started = crate::clock::now_minus(Duration::from_secs(120));
    world
        .store
        .db()
        .execute("UPDATE question_ext SET pending_since = ?", [&started])
        .unwrap();
    let hosted = world.hosted(&row["world"]);
    world.pass(&hosted, mode_of(&row));
    assert_eq!(world.store.pending_since(world.id).unwrap(), Some(started));
}

/// `error` is no turn with a Stop hook to come: its grace and its refusals are one
/// wait, on one clock, so it strands in the end.
#[test]
fn an_error_terminal_keeps_its_clock_through_the_grace() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("error");
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world.pass(&hosted, Mode::default());
    let error = world.question().delivery_error.unwrap();
    assert_eq!(error, "pending: busy: the agent is error");
    assert!(
        world.store.pending_since(world.id).unwrap().is_some(),
        "the clock runs"
    );
}

/// A busy pass while working sets the grace's clock and leaves it running: the
/// grace must run out, pass after pass (live 2026-12-11, Bug 1: a stopped clock
/// read as 0 s waited, so the grace never ended and nothing was ever typed).
#[test]
fn a_working_pass_keeps_the_graces_clock() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world.pass(&hosted, Mode::default());
    let error = world.question().delivery_error.unwrap();
    assert_eq!(error, "pending: busy: the agent is working");
    assert!(world.store.pending_since(world.id).unwrap().is_some());
}

impl World {
    /// The clock, if it runs (it started moments ago), as it reads `ago` later.
    fn age_clock(&self, ago: Duration) {
        self.store
            .db()
            .execute(
                "UPDATE question_ext SET pending_since = ? WHERE id = ? AND pending_since IS NOT NULL",
                (crate::clock::now_minus(ago), self.id),
            )
            .unwrap();
    }
}

/// Claude Code "✻ Waiting for 3 background agents to finish": its turn is over,
/// the terminal reports `working` for as long as they run, and the box takes typed
/// input. The answer waits out the grace from its first busy pass, then is typed
/// `--if working`, once, however many passes follow.
fn a_working_terminal_is_typed_once_the_grace_runs_out(hook_live: bool) {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    w["hook_live"] = json!(hook_live);
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world.pass(&hosted, Mode::default());
    world.pass(&hosted, Mode::default());
    assert_eq!(*hosted.hc.tried.lock().unwrap(), 0, "within the grace");
    world.age_clock(BUSY_GRACE + Duration::from_secs(1));
    world.pass(&hosted, Mode::default());
    world.pass(&hosted, Mode::default());
    assert_eq!(*hosted.hc.sent_at.lock().unwrap(), ["working"]);
    assert_eq!(hosted.hc.typed.lock().unwrap().len(), 1);
    assert_eq!(world.state()["state"], "delivered");
}

#[test]
fn a_working_terminal_is_typed_once_its_busy_grace_runs_out() {
    a_working_terminal_is_typed_once_the_grace_runs_out(false);
}

/// Bug 2: a live hook bounds nothing when no tool call or turn end comes.
#[test]
fn a_working_terminal_whose_hook_is_live_is_typed_once_the_grace_runs_out() {
    a_working_terminal_is_typed_once_the_grace_runs_out(true);
}

/// The grace a working pass keeps strands nothing: a refused send past it stops
/// the clock, and a bad read after that starts a wait of its own.
#[test]
fn a_refusal_past_the_grace_stops_its_clock() {
    let (row, world) = world_of("working-left-at-the-send");
    let hosted = world.hosted(&row["world"]);
    world.pass(&hosted, mode_of(&row));
    assert_eq!(world.store.pending_since(world.id).unwrap(), None);
}

impl World {
    /// The row waits for idle after its busy miss, on a clock `ago` old.
    fn waiting_for_idle(&self, ago: Duration) {
        let db = self.store.db();
        let error = format!("pending: {}", inbox_core::deliver::BUSY_WAIT_IDLE);
        db.execute(
            "UPDATE questions SET delivery_error = ? WHERE id = ?",
            (error, self.id),
        )
        .unwrap();
        db.execute(
            "UPDATE question_ext SET busy_attempts = 1, pending_since = ? WHERE id = ?",
            (crate::clock::now_minus(ago), self.id),
        )
        .unwrap();
    }

    /// The clock started within the last `secs` seconds.
    fn clock_younger_than(&self, secs: u64) -> bool {
        let since = self.store.pending_since(self.id).unwrap().unwrap();
        since > crate::clock::now_minus(Duration::from_secs(secs))
    }
}

/// Time already waited is time waited: after a minute at `busy: the agent is
/// error`, a terminal that turns `working` is past the grace, and is typed
/// `--if working` at once (which a turn end or a dialog still refuses), hook or not.
fn an_error_wait_counts_toward_the_grace(hook_live: bool) {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    w["hook_live"] = json!(hook_live);
    w["pending_for"] = json!(60);
    w["pending_reason"] = json!("busy: the agent is error");
    let world = World::new(&w);
    let hosted = world.hosted(&w);
    world.pass(&hosted, Mode::default());
    assert_eq!(*hosted.hc.sent_at.lock().unwrap(), ["working"]);
    assert_eq!(world.state()["state"], "delivered");
}

#[test]
fn an_error_terminal_that_turns_working_is_typed_past_the_grace() {
    an_error_wait_counts_toward_the_grace(false);
}

#[test]
fn an_error_terminal_that_turns_working_with_a_live_hook_is_typed_past_the_grace() {
    an_error_wait_counts_toward_the_grace(true);
}

/// A terminal that flips between `error` and `working` never holds the answer
/// back (review of the busy-grace fix, round 3): each error pass after the grace
/// carries its clock on, capped, so the next working pass types it, once.
#[test]
fn an_error_status_that_comes_and_goes_does_not_hold_the_answer_back() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    let mut error = w.clone();
    error["status"] = json!("error");
    let world = World::new(&w);
    let good = world.hosted(&w);
    world.pass(&good, Mode::default());
    for _ in 0..5 {
        world.pass(&world.hosted(&error), Mode::default());
        world.pass(&good, Mode::default());
        world.age_clock(BUSY_GRACE + Duration::from_secs(1));
    }
    assert_eq!(*good.hc.sent_at.lock().unwrap(), ["working"]);
    assert_eq!(good.hc.typed.lock().unwrap().len(), 1);
    assert_eq!(world.state()["state"], "delivered");
}

/// A working grace's clock, capped, carried by an `error` pass: the strand rule
/// counts its own time from there, not the hour the working wait ran.
#[test]
fn an_error_pass_after_a_long_working_wait_does_not_strand() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("error");
    w["pending_for"] = json!(3600);
    let world = World::new(&w);
    world.pass(&world.hosted(&w), Mode::default());
    let error = world.question().delivery_error.unwrap();
    assert!(error.starts_with("pending: waiting:"), "{error}");
    assert!(world.clock_younger_than(BUSY_GRACE.as_secs() + 5));
}

/// Reads that fail now and then never hold a working terminal's answer back
/// (review of the busy-grace fix, round 2): each bad read carries the grace's
/// clock on, capped at the grace, so the first good pass past the grace types it,
/// once. Before, each bad read restarted the clock and each good pass the grace,
/// and the answer waited forever, as in the live bug.
#[test]
fn reads_that_fail_now_and_then_do_not_hold_the_answer_back() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    let mut unread = w.clone();
    unread["record"] = json!("missing");
    let world = World::new(&w);
    let good = world.hosted(&w);
    world.pass(&good, Mode::default());
    for _ in 0..5 {
        world.pass(&world.hosted(&unread), Mode::default());
        world.age_clock(BUSY_GRACE + Duration::from_secs(1));
        world.pass(&good, Mode::default());
        world.age_clock(BUSY_GRACE + Duration::from_secs(1));
    }
    assert_eq!(*good.hc.sent_at.lock().unwrap(), ["working"]);
    assert_eq!(good.hc.typed.lock().unwrap().len(), 1);
    assert_eq!(world.state()["state"], "delivered");
}

/// The time an unreadable terminal waited counts as the grace's once it reads
/// `working`: it is typed `--if working` at once, which a turn end or a dialog
/// still refuses.
#[test]
fn an_unread_terminal_that_turns_out_working_is_typed_if_still_working() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    let mut unread = w.clone();
    unread["record"] = json!("missing");
    let world = World::new(&w);
    world.pass(&world.hosted(&unread), Mode::default());
    world.age_clock(Duration::from_secs(60));
    let hosted = world.hosted(&w);
    world.pass(&hosted, Mode::default());
    assert_eq!(*hosted.hc.sent_at.lock().unwrap(), ["working"]);
    assert_eq!(world.state()["state"], "delivered");
}

/// Its busy miss spent, a working terminal's answer waits for idle pass after
/// pass, as a pane's does: the clock runs on, so the hook's wait, which the grace
/// bounds, does not come back every grace (review finding 2).
#[test]
fn a_working_answer_waiting_for_idle_stays_so() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    w["hook_live"] = json!(true);
    let world = World::new(&w);
    world.waiting_for_idle(Duration::from_secs(60));
    let hosted = world.hosted(&w);
    let waiting = format!("pending: {}", inbox_core::deliver::BUSY_WAIT_IDLE);
    for _ in 0..3 {
        world.pass(&hosted, Mode::default());
        assert_eq!(world.question().delivery_error.unwrap(), waiting);
    }
    assert_eq!(*hosted.hc.tried.lock().unwrap(), 0);
}

/// A working terminal's busy wait lends a bad read after it at most the grace:
/// an hour waiting for idle, then bad reads, strand nothing until they have
/// waited 300 s of their own (review finding 4).
#[test]
fn a_long_wait_for_idle_then_a_bad_read_does_not_strand() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    w["record"] = json!("missing");
    let world = World::new(&w);
    world.waiting_for_idle(Duration::from_secs(3600));
    for _ in 0..2 {
        world.pass(&world.hosted(&w), Mode::default());
        let error = world.question().delivery_error.unwrap();
        assert!(
            error.starts_with("pending: waiting: cannot read"),
            "{error}"
        );
        assert!(world.clock_younger_than(BUSY_GRACE.as_secs() + 5));
    }
}

/// After most of a working grace, a bad read carries the grace's clock on as it
/// is: the grace still runs out on time, and nothing strands.
#[test]
fn a_bad_read_after_a_working_grace_carries_its_clock() {
    let mut w = rows().remove(0)["world"].clone();
    w["status"] = json!("working");
    w["pending_for"] = json!(19);
    w["record"] = json!("missing");
    let world = World::new(&w);
    world.pass(&world.hosted(&w), Mode::default());
    let error = world.question().delivery_error.unwrap();
    assert!(
        error.starts_with("pending: waiting: cannot read"),
        "{error}"
    );
    assert!(
        !world.clock_younger_than(15),
        "the grace's clock, not a new one"
    );
    assert!(world.clock_younger_than(25));
}
