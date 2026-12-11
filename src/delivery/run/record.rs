//! The outcomes of a pane's pass, each carried out the moment the decision
//! settles it (Python writes it at that point of `deliver_batch`): a store
//! write under the pass's claim, or a verify-later job handed over right
//! after its prompt. Once the pass is halted, nothing more is written.

use std::time::Duration;

use inbox_core::deliver::{
    BUSY_WAIT_IDLE, NOT_IDLE, Outcome, STRANDED, TERMINAL_UNREAD, terminal_unread,
};

use super::BUSY_GRACE;
use super::look::PaneLook;
use crate::clock::now_minus;
use crate::delivery::terminal::SHARED;
use crate::store::questions::PENDING;
use crate::store::{Claim, Store};

/// The pending reason of the busy grace (`busy: the agent is <status>`).
const BUSY_AT: &str = "busy: the agent is ";
/// The prefix of every busy wait: the grace's, the hook's, the wait for idle.
const BUSY: &str = "busy:";

/// How long an answer may wait on a core terminal before it shows as not delivered.
pub const STRAND_AFTER: Duration = Duration::from_secs(300);

impl PaneLook<'_, '_> {
    /// Carries out answer `id`'s outcome; a failed write halts the pass.
    pub(super) fn record_outcome(&mut self, id: i64, outcome: &Outcome) {
        if self.halted() {
            return;
        }
        if *outcome == Outcome::VerifyLater {
            // building the job reads its plans: a failure there halts the
            // pass before the job goes out (Python raises before `verify_later`)
            if let Some(job) = self.job_of(id)
                && !self.halted()
                && let Some(later) = self.later.as_mut()
            {
                later(job);
            }
            return;
        }
        let waits = self.core && self.waits_unseen(outcome);
        let graced = self.core && !waits && self.in_grace(outcome);
        // the grace and a wait with no end share the clock, never the time: a
        // switch from the one to the other starts it afresh
        let prior = self.prior_reason(id);
        // a terminal that could not be read right after a working grace carries the
        // grace's clock, capped at the grace: a grace that ran out stays run out, so
        // reads that fail now and then never hold the answer back, and the strand
        // rule still waits its own time before it gives up
        let carried = self.core && unread(outcome) && prior.is_some_and(graced_only);
        let afresh = !carried
            && ((graced && !prior.is_some_and(grace_clock))
                || (waits && prior.is_some_and(graced_only)));
        let stranded = (waits && !afresh && !carried)
            .then(|| self.stranded(id, outcome))
            .flatten();
        let Some(claim) = self.claims.get(&id) else {
            return;
        };
        let outcome = stranded.as_ref().unwrap_or(outcome);
        // the outcome first: `set_pending` of a busy reason sets the clock as well
        let store = self.ctx.store;
        let written = write(store, id, claim, outcome).and_then(|()| match (self.core, waits) {
            (false, _) => Ok(()),
            _ if carried => store.cap_waiting(id, BUSY_GRACE),
            _ if afresh => store
                .stop_waiting(id)
                .and_then(|()| store.start_waiting(id)),
            (true, true) => store.start_waiting(id),
            // the busy grace counts on: stopped here, it would never run out
            (true, false) if graced => Ok(()),
            (true, false) => store.stop_waiting(id),
        });
        if let Err(e) = written {
            self.error = Some(e);
        }
    }
}

impl<'c> PaneLook<'c, '_> {
    /// A wait with no end in sight: a core terminal that refuses (not `working`,
    /// which is typed `--if working` past the busy grace, its hook or a turn end
    /// carrying it before) or cannot be read. A draft or a dialog has a person to
    /// clear them, and every other outcome ends or restarts the wait.
    fn waits_unseen(&self, outcome: &Outcome) -> bool {
        let Outcome::Pending(reason) = outcome else {
            return false;
        };
        let working = self.working();
        // `busy: the agent is error`: the grace before the send, on the same clock
        let refused = reason.starts_with(NOT_IDLE) || reason.starts_with(BUSY_AT);
        // a twin has a person to end it, as a draft or a dialog has: no clock
        let twin = *reason == terminal_unread(SHARED);
        (reason.starts_with(TERMINAL_UNREAD) && !twin) || (refused && !working)
    }

    /// A working agent's busy wait: `busy: the agent is working`, the hook's wait,
    /// which the grace bounds too, or the wait for idle after busy misses. Its clock
    /// must run on from pass to pass, or the grace never ends and nothing is ever
    /// typed (live 2026-12-11: "✻ Waiting for 3 background agents to finish"
    /// reports `working` for as long as they run), and the hook's wait would come
    /// back each grace in place of the wait for idle. It strands nothing: a working
    /// terminal has no wait with no end, and one after it starts its clock afresh.
    fn in_grace(&self, outcome: &Outcome) -> bool {
        let Outcome::Pending(reason) = outcome else {
            return false;
        };
        self.working() && reason.starts_with(BUSY)
    }

    fn working(&self) -> bool {
        self.agent.as_ref().is_some_and(|a| a.status == "working")
    }

    /// Answer `id`'s pending reason before this pass, without its `pending: `.
    fn prior_reason(&self, id: i64) -> Option<&'c str> {
        self.q(id).delivery_error.as_deref()?.strip_prefix(PENDING)
    }

    /// Whether `pending_since` is the busy grace's clock for a working terminal:
    /// one a busy pass started (`set_pending` of a `busy:` reason). A core row's
    /// clock may be a wait's with no end instead (a terminal that could not be
    /// read, a refused send): its time is no busy time, and the grace starts at
    /// this pass, from the first busy moment, as everywhere else.
    pub(super) fn on_grace_clock(&self, id: i64) -> bool {
        !(self.core && self.working()) || self.prior_reason(id).is_some_and(grace_clock)
    }

    /// Such a wait that has gone on for [`STRAND_AFTER`], pass after pass, is no
    /// wait: the row then shows as not delivered and leaves the retry listing, so
    /// it costs no more `hc` runs. Its clock is `pending_since`, started by the
    /// first such pass and stopped by any other, so one bad read never strands it;
    /// a working terminal's busy wait keeps the clock for its grace, and the first
    /// such pass after it starts the clock afresh.
    fn stranded(&self, id: i64, outcome: &Outcome) -> Option<Outcome> {
        let Outcome::Pending(reason) = outcome else {
            return None;
        };
        let since = self.ctx.store.pending_since(id).ok().flatten()?;
        (!since.is_empty() && since <= now_minus(STRAND_AFTER))
            .then(|| Outcome::Failed(format!("{STRANDED}{}", plain(reason))))
    }
}

/// A working terminal's busy wait, whose clock was the grace's alone: every
/// `busy:` reason but `busy: the agent is <not working>` (`error`), whose grace
/// and refusals are one wait with no end, on one clock.
fn graced_only(reason: &str) -> bool {
    reason.starts_with(BUSY) && (!reason.starts_with(BUSY_AT) || reason == BUSY_WORKING)
}

/// Whether a working terminal's grace counts on the clock left by a pass with
/// `prior`: a working grace's own wait, or a terminal that could not be read (which
/// carries the grace's clock on, capped; see `record_outcome`). An unreadable
/// spell that began at rest lends its time too: the answer is then typed
/// `--if working` at once, which a turn end or a dialog still refuses. Not
/// `busy: the agent is error`, nor a refusal: their clock is a wait with no end.
fn grace_clock(prior: &str) -> bool {
    graced_only(prior) || prior.starts_with(TERMINAL_UNREAD)
}

/// An outcome that waits on a terminal that could not be read (a twin's included).
fn unread(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Pending(r) if r.starts_with(TERMINAL_UNREAD))
}

/// The busy grace's reason at `working`.
const BUSY_WORKING: &str = "busy: the agent is working";

fn plain(reason: &str) -> &str {
    reason.strip_prefix("waiting: ").unwrap_or(reason)
}

/// The store write of one outcome, under the pass's claim.
fn write(store: &Store, id: i64, claim: &Claim, outcome: &Outcome) -> rusqlite::Result<()> {
    match outcome {
        Outcome::Untouched | Outcome::Moved | Outcome::VerifyLater => Ok(()),
        Outcome::Failed(error) => store.record_delivery(id, Some(error), true, Some(claim), false),
        Outcome::Delivered { ack } => store.record_delivery(id, None, *ack, Some(claim), true),
        Outcome::SentUnverified => store.record_delivery(id, None, false, Some(claim), false),
        Outcome::Pending(reason) => store.set_pending(id, claim, reason),
        Outcome::BusyMiss => store.record_busy_miss(id, claim, BUSY_WAIT_IDLE),
    }
}
