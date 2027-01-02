//! The sync space between devices: opening the copies a transport holds,
//! merging them with this device's rows ([crate::space_merge]), writing
//! the result back, and pairing a new device.
//!
//! The transport only stores and lists notes ([Transport]): today the
//! hidden folder of one of the person's mailboxes ([Folder]), later a
//! self-hosted companion. What is merged, the generation and the schema
//! rule live here and in [crate::space_merge], and know nothing of IMAP;
//! which copies are taken, by who signed them, in [crate::space_trust].

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::feedback::{log, Level};
use crate::remote::{Remote, RemoteError};
use crate::space::{
    self, Device, Key, Note, PairAnswer, PairRequest, Pairing, SealedSpace, Space, SpaceError,
};
use crate::space_log::{self, Entry, Member, Members, Op};
use crate::space_merge::{self, Local, Tables, FORMAT, SCHEMA, SECRETS};
use crate::space_trust::{self, Anchor, Trust};
use crate::store::Applied;
use crate::Store;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error(transparent)]
    Space(#[from] SpaceError),
    #[error(transparent)]
    Store(#[from] crate::StoreError),
    /// The mailbox holds no space.
    #[error("no space in this mailbox")]
    NoSpace,
    /// Nobody answered the pairing request in time.
    #[error("the request expired")]
    Expired,
    /// A linked device answered "Not me".
    #[error("the request was refused")]
    Refused,
    /// The mailbox to move to holds a space this device can't open.
    #[error("another space is in this mailbox")]
    Taken,
    /// Every copy of the space this device can open is older than what it
    /// took, or not signed by a linked device: someone put an old copy
    /// back, or an unlinked device wrote one. Nothing is taken in.
    #[error("only an older copy of the space was found")]
    Rollback,
    /// This device was syncing with an older build: it trusts no copy
    /// until the person confirms it with the recovery phrase or a code.
    #[error("this device must be confirmed with the recovery phrase or a code")]
    Unverified,
    /// Two devices (these, by id) removed each other with nothing to tell
    /// which came first: nothing is taken until this device is linked
    /// again.
    #[error("two devices removed each other")]
    Conflict(Vec<String>),
    /// A linked device (this one, by id) removed this device: a signed
    /// entry of the log says so, and a copy it signed is sealed without
    /// this device.
    #[error("another device unlinked this one")]
    Unlinked(String),
    /// The recovery phrase typed was replaced since: copies sealed after
    /// it, by devices of the space it opens, need the newest one.
    #[error("this recovery phrase was replaced by a newer one")]
    PhraseReplaced,
    /// The space's generation can't count further.
    #[error("the space's generation is used up")]
    Generation,
    /// This device's secret no longer matches its recorded identity in the
    /// space (for example the keychain entry was wiped or replaced): sync
    /// pauses without overwriting the space until the person links again.
    #[error("this device's sync key changed or is missing")]
    IdentityLost,
}

pub type Result<T> = std::result::Result<T, SyncError>;

/// This device, as the space knows it, with its secret.
#[derive(Clone)]
pub struct Me {
    pub device: Device,
    pub secret: Key,
}

impl std::fmt::Debug for Me {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Me")
            .field("device", &self.device.id)
            .finish_non_exhaustive()
    }
}

/// Where the space's notes are kept. It stores and lists them; it doesn't
/// read them.
pub trait Transport: Send {
    /// Every note, oldest first, with the id to remove it by.
    fn notes(&mut self) -> impl Future<Output = Result<Vec<(String, Note)>>> + Send;
    /// Only pairing notes (requests, answers, refusals), skipping space
    /// blobs when the transport can inspect headers cheaply.
    fn request_notes(&mut self) -> impl Future<Output = Result<Vec<(String, Note)>>> + Send {
        self.notes()
    }
    /// Optional server wall-clock time in Unix seconds, when known.
    fn server_now(&self) -> Option<i64> {
        None
    }
    fn put(&mut self, note: &Note) -> impl Future<Output = Result<()>> + Send;
    fn remove(&mut self, ids: &[String]) -> impl Future<Output = Result<()>> + Send;
}

/// The hidden folder of the mailbox that holds the space, over IMAP or
/// JMAP.
pub struct Folder<'a> {
    remote: &'a mut Remote,
    mailbox: String,
}

impl<'a> Folder<'a> {
    /// `mailbox` is the address the notes are from and to.
    pub fn new(remote: &'a mut Remote, mailbox: &str) -> Self {
        Folder {
            remote,
            mailbox: mailbox.to_owned(),
        }
    }
}

impl Transport for Folder<'_> {
    async fn notes(&mut self) -> Result<Vec<(String, Note)>> {
        Ok(self.remote.space_notes().await?)
    }

    async fn request_notes(&mut self) -> Result<Vec<(String, Note)>> {
        Ok(self.remote.space_request_notes().await?)
    }

    async fn put(&mut self, note: &Note) -> Result<()> {
        let raw = note.to_message(&self.mailbox, space::now());
        Ok(self.remote.space_put(&raw).await?)
    }

    async fn remove(&mut self, ids: &[String]) -> Result<()> {
        Ok(self.remote.space_remove(ids).await?)
    }

    fn server_now(&self) -> Option<i64> {
        self.remote.server_now()
    }
}

/// Notes kept in memory, shared by clones: devices in a test, or a
/// transport's own cache.
#[derive(Clone, Default)]
pub struct Memory {
    notes: Arc<Mutex<Notes>>,
}

/// The last id given, and the notes.
type Notes = (u64, Vec<(String, Note)>);

impl Memory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every note as stored, to look at or put back.
    pub fn snapshot(&self) -> Vec<(String, Note)> {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .clone()
    }
}

impl Transport for Memory {
    async fn notes(&mut self) -> Result<Vec<(String, Note)>> {
        Ok(self.snapshot())
    }

    async fn put(&mut self, note: &Note) -> Result<()> {
        let mut n = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        n.0 += 1;
        let id = n.0.to_string();
        n.1.push((id, note.clone()));
        Ok(())
    }

    async fn remove(&mut self, ids: &[String]) -> Result<()> {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .retain(|(id, _)| !ids.contains(id));
        Ok(())
    }
}

fn lock(store: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}

/// The newest stored space, in this format or the old one.
fn newest(notes: &[(String, Note)]) -> Option<&SealedSpace> {
    let spaces = || {
        notes.iter().rev().filter_map(|(_, n)| match n {
            Note::Space(s) => Some(s),
            _ => None,
        })
    };
    spaces()
        .find(|s| !s.is_v1())
        .or_else(|| spaces().find(|s| s.is_v1()))
}

/// Whether the mailbox holds a space, without opening it: for "We found
/// your space".
pub async fn found(t: &mut impl Transport) -> Result<bool> {
    Ok(newest(&t.notes().await?).is_some())
}

/// The sealed space's few readable things, for "We found your space";
/// None when the mailbox holds none. Unsigned and in the clear: the mail
/// provider can change them, so they decide nothing but what is shown.
pub async fn about(t: &mut impl Transport) -> Result<Option<space::About>> {
    Ok(newest(&t.notes().await?).map(|s| s.about.clone()))
}

/// This device as it writes itself in the space: with its signing key.
fn device(me: &Me) -> Device {
    Device {
        sign: space::sign_public(&me.secret),
        ..me.device.clone()
    }
}

fn b64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn unb64(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// How a device opens the stored copies.
enum Opener<'a> {
    /// With its own wrap: a linked device.
    Me(&'a Me),
    /// With the content key a pairing handed over.
    Key(&'a Key),
    /// With the recovery phrase.
    Recovery(&'a Key),
}

impl Opener<'_> {
    fn open(&self, sealed: &SealedSpace) -> std::result::Result<Space, SpaceError> {
        match self {
            Opener::Me(me) => Space::open_as(sealed, &me.device.id, &me.secret),
            Opener::Key(key) => Space::open_with(sealed, key),
            Opener::Recovery(key) => Space::open_recovery(sealed, key),
        }
    }
}

/// Stored notes, by the id to remove them by, each with its digest
/// ([Note::digest]): an id alone could name another note one day.
type Ids = BTreeMap<String, String>;

/// The copies of the space this device takes, merged.
struct Opened {
    /// The newest copy taken, with the rows of the others merged in, the
    /// devices of all of them that still belong, and the log as this device
    /// now trusts it.
    space: Space,
    /// Every stored copy, to replace when writing.
    ids: Ids,
    /// Of those, the ones that hold nothing the newest lacks: they can go
    /// without writing another.
    stale: Ids,
    /// The lowest generation of those that hold something it lacks (its own,
    /// without any): what this device goes on trusting from until they are
    /// written as one.
    floor: u64,
    /// Some stored copy must be replaced by a new one: it holds something
    /// the newest lacks, or isn't one to take.
    replace: bool,
    /// The names of the devices this one unlinked in a copy whose writing
    /// it never saw confirmed (the answer got lost).
    unlinked: Vec<String>,
    /// That copy, or another like it, changed the recovery phrase.
    phrased: bool,
    /// Some copy was written slowly by a linked device, from what was there
    /// before the newest this device took.
    late: bool,
    /// When each device last wrote, as the other copies say: a slow one is
    /// read again until what it adds is written.
    seen: BTreeMap<String, i64>,
    /// Copies left out.
    refused: u32,
    /// What this device trusts after taking them.
    trust: Trust,
    /// Who belongs after taking them.
    members: Members,
    /// The content key and recovery phrase must change before the next
    /// write: a device that left or was unlinked may know them, or two
    /// unlinks happened at once.
    rotate: bool,
    /// The newest copy taken, as stored, to put back if the folder ever
    /// holds only older ones.
    sealed: Option<SealedSpace>,
    /// This device is joining: it writes itself in whatever else changed.
    joining: bool,
    /// Devices that turned sync off since this device last looked, by
    /// name: they still know the passwords the space carried.
    left: Vec<String>,
    /// An older build's space, opened with the recovery phrase: it has no
    /// log yet, and this device begins one.
    convert: bool,
    /// The folder held no copy to take: this device starts from its own
    /// newest one and writes again.
    rewrite: bool,
}

/// Opens the stored copies, keeps those [space_trust::judge] takes, and
/// merges them. An older build's space (unsigned, no log) is opened only
/// with the recovery phrase, and only when the folder holds nothing newer:
/// anyone who can write to the folder could seal one for a device's own
/// wrap.
///
/// `own` is the newest copy a linked device took or wrote, from its own
/// database: when the folder holds no copy it can take (older copies put
/// back, copies by a device that left since, or only copies it can't open
/// though it still belongs), it starts from that one and writes again,
/// which puts the folder right.
///
/// A copy older than the newest one this device took is an old one put
/// back, unless the linked device that signed it wrote it after the last
/// this device knows of it (`seen`, in seconds): then it was written
/// slowly, from what was there before, and its rows are merged like the
/// others'. The rows it still has from before the space's horizon that
/// the space hasn't any more were removed, and are left out.
///
/// A linked device is unlinked ([SyncError::Unlinked]) only when the log
/// says so, by an entry signed by a member, and a copy that member's
/// fellow members signed is sealed without it: a copy lacking its wrap
/// proves nothing by itself, since anyone who can write to the folder
/// can make one.
fn open_copies(
    notes: &[(String, Note)],
    trust: &Trust,
    opener: Opener<'_>,
    anchor: Anchor<'_>,
    own: Option<&SealedSpace>,
    seen: &BTreeMap<String, i64>,
    now_ms: i64,
) -> Result<Opened> {
    let me = match opener {
        Opener::Me(me) => Some(me),
        _ => None,
    };
    let linked = me.is_some();
    if linked && !trust.verified() {
        return Err(SyncError::Unverified);
    }
    // If this device's keychain secret changed or no longer matches the
    // identity recorded in its trusted log or last accepted copy, stop and
    // ask to link again — never treat it as a rollback or overwrite the
    // space with an old copy.
    if let Some(me) = me {
        let expected = Member::of(&device(me));
        if let Some(recorded) = trust.state().members.get(&me.device.id) {
            if recorded != &expected {
                return Err(SyncError::IdentityLost);
            }
        }
        if let Some(saved_copy) = own {
            if opener.open(saved_copy).is_err() {
                return Err(SyncError::IdentityLost);
            }
        }
    }
    let ids: Ids = notes
        .iter()
        .filter(|(_, n)| matches!(n, Note::Space(_)))
        .map(|(id, n)| (id.clone(), n.digest()))
        .collect();
    let mut failed = 0;
    let mut stored: Vec<(&SealedSpace, Option<Space>)> = Vec::new();
    // The ids of `stored`.
    let mut names: Vec<&String> = Vec::new();
    let mut v1 = Vec::new();
    for (id, note) in notes {
        let Note::Space(sealed) = note else { continue };
        if sealed.is_v1() {
            v1.push(sealed);
            continue;
        }
        names.push(id);
        match opener.open(sealed) {
            Ok(s) => stored.push((sealed, Some(s))),
            Err(SpaceError::Newer) => return Err(SpaceError::Newer.into()),
            Err(SpaceError::NotLinked) => stored.push((sealed, None)),
            Err(_) => {
                failed += 1;
                stored.push((sealed, None));
            }
        }
    }
    let any_open = stored.iter().any(|(_, s)| s.is_some());
    if stored.is_empty() {
        if let Opener::Recovery(_) = opener {
            let mut last = SyncError::NoSpace;
            for sealed in v1.into_iter().rev() {
                match opener.open(sealed) {
                    Ok(space) => {
                        return Ok(Opened {
                            space,
                            ids,
                            stale: Ids::new(),
                            floor: 0,
                            replace: true,
                            unlinked: Vec::new(),
                            phrased: false,
                            late: false,
                            seen: BTreeMap::new(),
                            refused: 0,
                            trust: Trust::default(),
                            members: Members::new(),
                            rotate: false,
                            sealed: None,
                            joining: false,
                            left: Vec::new(),
                            convert: true,
                            rewrite: false,
                        })
                    }
                    Err(e) => last = e.into(),
                }
            }
            return Err(last);
        }
        return Err(if v1.is_empty() {
            SyncError::NoSpace
        } else if linked {
            log_refused(1);
            SyncError::Rollback
        } else {
            SpaceError::Sealed.into()
        });
    }
    if !linked && !any_open {
        // The phrase, or the key a pairing handed over, opens none of them.
        // A phrase some copy's log once put in force was replaced since.
        if let Anchor::Phrase(public) = anchor {
            let once = stored.iter().flat_map(|(s, _)| &s.log).any(|e| {
                matches!(&e.op, Op::Phrase { recovery } | Op::Genesis { recovery, .. }
                    if recovery.as_slice() == public)
            });
            if once {
                return Err(SyncError::PhraseReplaced);
            }
        }
        return Err(SpaceError::Sealed.into());
    }
    let copies: Vec<space_trust::Stored<'_>> = stored
        .iter()
        .map(|(sealed, s)| (*sealed, s.as_ref()))
        .collect();
    let verdict = space_trust::judge(trust, anchor, &copies);
    if verdict.overflow {
        log(
            Level::Warn,
            "space",
            "the copies of the sync space carry more log entries than one reading takes",
        );
        return Err(if linked {
            SyncError::Rollback
        } else {
            SpaceError::Sealed.into()
        });
    }
    if !verdict.conflict.is_empty() {
        return Err(SyncError::Conflict(verdict.conflict.into_iter().collect()));
    }
    let members = verdict.state.members.clone();
    if let Anchor::Phrase(public) = anchor {
        // Copies the phrase can't open, signed by a device of the space it
        // opens, whose log replaces the phrase: they were sealed after it.
        // An older copy (sealed while it was still in force, and put back)
        // brings nothing the opened ones don't have, and doesn't count.
        // One from a build that kept the log inside can't be told apart:
        // it counts, as before.
        let root = &verdict.trust.root;
        let mut stop = None;
        let newer = copies.iter().any(|(sealed, space)| {
            if space.is_some()
                || !members
                    .get(&sealed.signer)
                    .is_some_and(|m| sealed.signed_by(&m.sign))
            {
                return false;
            }
            if sealed.log.is_empty() {
                return true;
            }
            let e = space_log::evaluate(
                verdict.trust.log.iter().chain(&sealed.log).cloned(),
                root,
                &Default::default(),
            );
            if !e.conflict.is_empty() {
                stop.get_or_insert(e.conflict);
                return false;
            }
            e.state.recovery.as_deref() != Some(public)
        });
        if newer {
            return Err(SyncError::PhraseReplaced);
        }
        if let Some(who) = stop {
            return Err(SyncError::Conflict(who.into_iter().collect()));
        }
    }
    let mut refused = verdict.refused + failed;
    let mut quit = Vec::new();
    let mut cut = Vec::new();
    let mut phrased = false;
    let mut trusted = verdict.trust.clone();
    if let Some(me) = me {
        let id = me.device.id.as_str();
        let before = trust.state().members;
        if !members.contains_key(id) {
            // Removed by an entry that counts: believed only from a copy a
            // member signed without this device's key.
            let signed_without = copies.iter().any(|(sealed, _)| {
                !sealed.sealed_for(id)
                    && members
                        .get(&sealed.signer)
                        .or_else(|| before.get(&sealed.signer))
                        .is_some_and(|m| sealed.signed_by(&m.sign))
            });
            return Err(match verdict.eval.removed_by(id) {
                Some(by) if signed_without => SyncError::Unlinked(by.to_owned()),
                _ => {
                    log_refused(refused.max(1));
                    SyncError::Rollback
                }
            });
        }
        // A member that left this device out over a removal of it this
        // device doesn't take (one made beside its own): said as an older
        // copy left out, and written over.
        refused += copies
            .iter()
            .filter(|(sealed, space)| {
                space.is_none()
                    && members.contains_key(&sealed.signer)
                    && sealed.log.iter().any(|e| e.removes() == Some(id))
            })
            .count() as u32;
        // Devices that turned sync off since this one last looked.
        quit = before
            .into_keys()
            .filter(|d| !members.contains_key(d))
            .filter(|d| verdict.eval.removed_by(d) == Some(d.as_str()))
            .collect();
        // What this device wrote and never knew it had: the copy went, its
        // answer didn't come back. It stands by its removals, and the
        // person is asked what an unlink asks.
        for e in &verdict.eval.kept {
            let entry = e.id();
            if e.by != id
                || !verdict.eval.accepted.contains(&entry)
                || trust.log.iter().any(|k| k.id() == entry)
            {
                continue;
            }
            match &e.op {
                Op::Remove { device } if !members.contains_key(device) => {
                    trusted.own.insert(entry);
                    cut.push(device.clone());
                }
                Op::Phrase { .. } => phrased = true,
                _ => {}
            }
        }
    }
    let top = verdict.accepted.iter().copied().max_by(|&a, &b| {
        let (sa, ca) = copies[a];
        let (sb, cb) = copies[b];
        let (ca, cb) = (ca.expect("taken"), cb.expect("taken"));
        (ca.content.generation, &sa.signer).cmp(&(cb.content.generation, &sb.signer))
    });
    // A newest copy with the phrase in force, for members only, has the key
    // made after the last of those who went: older copies with the key from
    // before, which the folder may never delete, don't call for another, or
    // devices would change it for ever.
    let rotate_for = |top: usize| {
        let space = |i: usize| copies[i].1.expect("taken");
        let secrets = |i: usize| (space(i).content_key().0, space(i).content.recovery_sign());
        let (key, phrase) = secrets(top);
        verdict.state.recovery.as_ref() != Some(&phrase)
            || verdict.accepted.iter().any(|&i| {
                let (k, p) = secrets(i);
                let outsider = copies[i].0.readers().any(|r| !members.contains_key(r));
                (k == key && outsider) || (k != key && p == phrase)
            })
    };
    let mut rotate = verdict.rotate && top.is_none_or(rotate_for);
    let own = own
        .filter(|_| linked)
        .and_then(|s| Some((s.clone(), opener.open(s).ok()?)));
    // Their names, from any copy that still lists them.
    let name_of = |gone: &String| {
        copies
            .iter()
            .filter_map(|(_, s)| *s)
            .chain(own.as_ref().map(|(_, s)| s))
            .flat_map(|s| &s.content.devices)
            .find(|d| &d.id == gone)
            .map(|d| d.name.clone())
    };
    let left: Vec<String> = quit.iter().filter_map(name_of).collect();
    let unlinked: Vec<String> = cut
        .iter()
        .map(|gone| name_of(gone).unwrap_or_default())
        .collect();
    // Of the older copies, those their writer wrote after the last this
    // device saw of it. The copies beside it may know of later ones: others
    // merged it already, and the folder still has it.
    let wrote_at = |s: &Space, id: &str| {
        let d = s.content.devices.iter().find(|d| d.id == id)?;
        Some(d.last_seen)
    };
    let (late, old): (Vec<usize>, Vec<usize>) = verdict.older.iter().partition(|&&i| {
        let signer = copies[i].0.signer.as_str();
        let at = copies[i].1.and_then(|s| wrote_at(s, signer));
        let mine = own.as_ref().and_then(|(_, s)| wrote_at(s, signer));
        me.is_some_and(|me| me.device.id != signer) && at > mine.max(seen.get(signer).copied())
    });
    refused += old.len() as u32;
    let rewrite = top.is_none();
    if rewrite && verdict.left == 0 && late.is_empty() {
        // Nothing in the folder could be taken: said, and written over.
        refused = refused.max(1);
    }
    if refused > 0 {
        log_refused(refused);
    }
    let (top_sealed, mut space) = match (top, own) {
        (Some(top), _) => (copies[top].0.clone(), copies[top].1.expect("taken").clone()),
        (None, Some((sealed, space))) => {
            // Its own newest copy: taken before, so trusted then; written
            // again with a new key if it was sealed for anyone gone since.
            rotate |= sealed.readers().any(|r| !members.contains_key(r))
                || Some(space.content.recovery_sign()) != verdict.state.recovery;
            (sealed, space)
        }
        (None, None) => {
            return Err(if linked {
                SyncError::Rollback
            } else {
                SpaceError::NotLinked.into()
            })
        }
    };
    let mut stale = Ids::new();
    let mut floor = verdict.trust.generation;
    let mut replace = ids.len() > verdict.accepted.len()
        || verdict
            .trust
            .log
            .iter()
            .any(|e| !space.content.log.contains(e));
    let newest = space.content.tables.clone();
    for &i in &verdict.accepted {
        let other = copies[i].1.expect("taken");
        space.content.horizon = space.content.horizon.max(other.content.horizon);
        if Some(i) == top {
            continue;
        }
        space_merge::merge(&mut space.content.tables, &other.content.tables);
        // Against the newest alone: what another of them has too is in no
        // written copy yet.
        let mut both = newest.clone();
        space_merge::merge(&mut both, &other.content.tables);
        if space_merge::same(&newest, &both) {
            stale.extend(
                ids.get_key_value(names[i])
                    .map(|(id, d)| (id.clone(), d.clone())),
            );
        } else {
            // Its rows are only there until the merged copy is written.
            replace = true;
            floor = floor.min(other.content.generation);
        }
        for d in &other.content.devices {
            match space.content.devices.iter_mut().find(|x| x.id == d.id) {
                Some(x) => x.last_seen = x.last_seen.max(d.last_seen),
                None => space.content.devices.push(d.clone()),
            }
        }
    }
    let horizon = space
        .content
        .horizon
        .min(now_ms - space_merge::TOMBSTONE_MIN);
    let devices = &space.content.devices;
    let taken = devices
        .iter()
        .map(|d| (d.id.clone(), d.last_seen))
        .collect();
    for &i in &late {
        let other = &copies[i].1.expect("opened").content;
        let mut rows = other.tables.clone();
        for (table, rows) in &mut rows {
            let here = space.content.tables.get(table);
            rows.retain(|gid, r| r.s.t >= horizon || here.is_some_and(|h| h.contains_key(gid)));
        }
        space_merge::merge(&mut space.content.tables, &rows);
        // Merged by another device already: like those above, it only goes.
        let mut both = newest.clone();
        space_merge::merge(&mut both, &rows);
        if top.is_some() && space_merge::same(&newest, &both) {
            stale.extend(
                ids.get_key_value(names[i])
                    .map(|(id, d)| (id.clone(), d.clone())),
            );
        }
        for d in &other.devices {
            match space.content.devices.iter_mut().find(|x| x.id == d.id) {
                Some(x) => x.last_seen = x.last_seen.max(d.last_seen),
                None => space.content.devices.push(d.clone()),
            }
        }
    }
    space
        .content
        .devices
        .retain(|d| members.contains_key(&d.id));
    space.content.log = verdict.trust.log.clone();
    Ok(Opened {
        space,
        ids,
        stale,
        floor,
        replace,
        unlinked,
        phrased,
        late: !late.is_empty(),
        seen: taken,
        refused,
        trust: trusted,
        members,
        rotate,
        sealed: Some(top_sealed),
        joining: false,
        left,
        convert: false,
        rewrite,
    })
}

fn log_refused(n: u32) {
    log(
        Level::Warn,
        "space",
        &format!("refused {n} copies of the sync space: older, or not signed by a linked device"),
    );
}

/// `notes` without the ones this device replaced already and the folder
/// didn't delete ([Local::leftover]): they say nothing new, and are no
/// warning. Forgets those that are gone.
fn current(mut notes: Vec<(String, Note)>, local: &mut Local) -> Vec<(String, Note)> {
    if local.leftover.is_empty() {
        return notes;
    }
    let mut there = Ids::new();
    notes.retain(|(id, n)| match local.leftover.get(id) {
        Some(d) if *d == n.digest() => {
            there.insert(id.clone(), d.clone());
            false
        }
        _ => true,
    });
    local.leftover = there;
    notes
}

/// The time in milliseconds, by the server's clock when it tells.
fn now_ms(t: &impl Transport) -> i64 {
    t.server_now()
        .map_or_else(space_merge::now_ms, |s| s.saturating_mul(1000))
}

/// Takes in when each of `devices` last wrote: what was seen of one is
/// not forgotten, whatever a later copy says.
fn learn(seen: &mut BTreeMap<String, i64>, devices: &[Device]) {
    for d in devices {
        let at = seen.entry(d.id.clone()).or_insert(d.last_seen);
        *at = d.last_seen.max(*at);
    }
}

/// Opens the space `notes` hold as this device, as its trust (and its own
/// newest copy) allow.
fn open_notes(notes: &[(String, Note)], me: &Me, local: &Local, now_ms: i64) -> Result<Opened> {
    if !notes.iter().any(|(_, n)| matches!(n, Note::Space(_))) {
        return Err(SyncError::NoSpace);
    }
    let own = unb64(&local.last_copy).and_then(|b| SealedSpace::from_bytes(&b).ok());
    let opened = open_copies(
        notes,
        &local.trust,
        Opener::Me(me),
        Anchor::Linked,
        own.as_ref(),
        &local.seen,
        now_ms,
    )?;
    // [open_copies] says Unlinked, with proof, before it gets here.
    if !opened.members.contains_key(&me.device.id) {
        return Err(SyncError::Rollback);
    }
    Ok(opened)
}

/// The space as this linked device last took or wrote it, to write again
/// when the folder holds none at all: someone emptied or deleted it from
/// another app, or the server lost it. Nothing there is overwritten, and it
/// is sealed only for the devices this one trusts. A space its last device
/// deleted has no linked device left to put it back; one that was moved
/// leaves a note.
///
/// None when this device has no copy of its own it can open.
fn put_back(local: &Local, me: &Me) -> Option<Opened> {
    let trust = local.trust.clone();
    if !trust.verified() {
        return None;
    }
    let state = trust.state();
    if state.members.get(&me.device.id) != Some(&Member::of(&device(me))) {
        return None;
    }
    let sealed = SealedSpace::from_bytes(&unb64(&local.last_copy)?).ok()?;
    let mut space = Opener::Me(me).open(&sealed).ok()?;
    // Sealed for anyone gone since: a new key.
    let rotate = sealed.readers().any(|r| !state.members.contains_key(r))
        || Some(space.content.recovery_sign()) != state.recovery;
    space
        .content
        .devices
        .retain(|d| state.members.contains_key(&d.id));
    space.content.log = trust.log.clone();
    log(
        Level::Warn,
        "space",
        "the mailbox holds no sync space any more: writing this device's copy again",
    );
    Some(Opened {
        space,
        ids: Ids::new(),
        stale: Ids::new(),
        floor: trust.generation,
        replace: false,
        unlinked: Vec::new(),
        phrased: false,
        seen: BTreeMap::new(),
        late: false,
        refused: 0,
        members: state.members,
        trust,
        rotate,
        sealed: Some(sealed),
        joining: false,
        left: Vec::new(),
        convert: false,
        rewrite: true,
    })
}

async fn open_checked(t: &mut impl Transport, me: &Me, local: &mut Local) -> Result<Opened> {
    let notes = current(t.notes().await?, local);
    open_notes(&notes, me, local, now_ms(t))
}

/// Opens the space as this device.
pub async fn open(t: &mut impl Transport, store: &Mutex<Store>, me: &Me) -> Result<Space> {
    let mut local = lock(store).space_local()?;
    Ok(open_checked(t, me, &mut local).await?.space)
}

/// The generation after the newest one `trust` took and `space` claims.
fn next_generation(trust: &Trust, space: &Space) -> Result<u64> {
    trust
        .generation
        .max(space.content.generation)
        .checked_add(1)
        .filter(|g| *g <= space_trust::MAX_GENERATION)
        .ok_or(SyncError::Generation)
}

/// Seals `space` as `me` for the members `trust` names (and the recovery
/// phrase), lists this device as seen, writes it and drops the copies it
/// replaces. Returns it as stored, and the copies the folder didn't drop.
/// When it was last seen only goes forward, so that no copy it wrote before
/// says a later time, whatever the clocks did since (`seen`: [Local::seen]).
async fn put(
    t: &mut impl Transport,
    space: &mut Space,
    me: &Me,
    trust: &Trust,
    seen: &BTreeMap<String, i64>,
    older: Ids,
) -> Result<(SealedSpace, Ids)> {
    let members = trust.state().members;
    let dev = device(me);
    let listed = space.content.devices.iter().find(|d| d.id == dev.id);
    let before = listed
        .map(|d| d.last_seen)
        .max(seen.get(&dev.id).copied())
        .unwrap_or_default();
    space.link(&dev);
    let now = t.server_now().unwrap_or_else(space::now);
    space.content.touch(&dev, now.max(before.saturating_add(1)));
    space
        .content
        .devices
        .retain(|d| members.contains_key(&d.id));
    space.content.log = trust.log.clone();
    let sealed = space.seal_for(&me.device.id, &me.secret, &members);
    t.put(&Note::Space(sealed.clone())).await?;
    Ok((sealed, drop_notes(t, older).await))
}

/// Removes `notes` from the folder. Returns them when it couldn't: what
/// was written stands all the same, and the next round tries again.
async fn drop_notes(t: &mut impl Transport, notes: Ids) -> Ids {
    if notes.is_empty() {
        return notes;
    }
    let ids: Vec<String> = notes.keys().cloned().collect();
    match t.remove(&ids).await {
        Ok(()) => Ids::new(),
        Err(_) => {
            log(
                Level::Warn,
                "space",
                &format!(
                    "{} replaced notes of the sync space are still there",
                    ids.len()
                ),
            );
            notes
        }
    }
}

/// An entry by this device, after the newest ones `trust` takes.
fn entry(trust: &Trust, op: Op, me: &Me) -> Entry {
    Entry::new(trust.state().heads, op, &me.device.id, &me.secret)
}

/// What a sync round did.
#[derive(Debug)]
pub struct Report {
    pub space: Space,
    /// This device's changes went to the space.
    pub pushed: bool,
    /// What another device's changes did here: passwords for the
    /// keychain, accounts added, accounts to remove now, and removals
    /// waiting for the person.
    pub applied: Applied,
    /// The space was written by a newer version: this device reads what it
    /// understands, and writes nothing until it is updated.
    pub outdated: bool,
    /// Copies of the space left out: older, or not signed by a linked
    /// device.
    pub refused: u32,
    /// The merge changed the recovery phrase.
    pub recovery_changed: bool,
    /// Pending non-QR pairing requests found in the same fetch.
    pub requests: Vec<PairRequest>,
    /// Significant clock skew (>10 min) was detected on this round.
    pub clock_skew: bool,
}

#[derive(Debug)]
pub enum Round {
    Done(Box<Report>),
    /// Another device (this one, by id) unlinked this one: nothing is
    /// taken or written. What this device trusts stays, so Devices & sync
    /// can say who did it, until the person links it again or turns sync
    /// off here.
    Unlinked(String),
    /// Another device moved the space to this address's mailbox: nothing
    /// was taken or written here. The caller follows when the space there
    /// is one this device takes ([follows]), and goes on here with
    /// [round_here] when it isn't.
    Moved(String),
    /// The space is in a format newer than this build: nothing happens
    /// until it is updated.
    Newer,
    /// This device trusts no copy yet (it was syncing with an older build
    /// of Piuma): nothing is taken or written until the person confirms it
    /// with the recovery phrase or a code from a linked device.
    Unverified,
    /// Two devices removed each other and nothing tells which came first
    /// (these, by id): nothing is taken or written until the person links
    /// this device again from a device they still have.
    Conflict(Vec<String>),
    /// This device's keychain secret no longer matches its recorded
    /// identity: sync stopped without overwriting the space until the
    /// person links this device again.
    IdentityLost,
}

/// How often a quiet device marks itself seen, in seconds (for "active 2 hours ago").
pub const TOUCH_EVERY: i64 = 60 * 60;

/// Secrets in `doc` only as digests take the value `remote` has for the
/// same write.
fn hydrate(doc: &mut Tables, remote: &Tables) {
    let Some(theirs) = remote.get(SECRETS) else {
        return;
    };
    if let Some(mine) = doc.get_mut(SECRETS) {
        for (gid, row) in mine.iter_mut() {
            if row.del || row.v.contains_key("value") {
                continue;
            }
            if let Some(r) = theirs.get(gid).filter(|r| r.s == row.s && !r.del) {
                *row = r.clone();
            }
        }
    }
}

/// Passwords as this device keeps them: a digest in place of the value.
pub(crate) fn strip(doc: &mut Tables, digest: &dyn Fn(&str, &str) -> String) {
    if let Some(secrets) = doc.get_mut(SECRETS) {
        for (gid, row) in secrets.iter_mut() {
            if let Some(v) = row.v.remove("value") {
                let d = digest(gid, v.as_str().unwrap_or_default());
                row.v.insert("digest".into(), d.into());
            }
        }
    }
}

/// The rows to write: passwords this device has no value for are left to
/// the device that has them.
fn writable(doc: &Tables) -> Tables {
    let mut out = doc.clone();
    if let Some(secrets) = out.get_mut(SECRETS) {
        secrets.retain(|_, r| r.del || r.v.contains_key("value"));
    }
    out
}

fn digest_for(me: &Me) -> impl Fn(&str, &str) -> String {
    let key = space::local_key(&me.secret, "digest");
    move |gid: &str, value: &str| space::digest(&key, gid, value)
}

/// Saves `local` with its passwords as digests.
fn save(store: &Mutex<Store>, local: &Local, me: &Me) -> Result<()> {
    let mut kept = local.clone();
    strip(&mut kept.doc, &digest_for(me));
    lock(store).set_space_local(&kept)?;
    Ok(())
}

/// Keeps what a round wrote: `sealed`, as `trust` allows, leaving
/// `leftover` behind. `local` is what the round saved before it went to
/// the server: what changed here since stays, for the next round.
fn wrote(
    store: &Mutex<Store>,
    local: &Local,
    trust: Trust,
    sealed: &SealedSpace,
    devices: &[Device],
    leftover: Ids,
    phrased: bool,
) -> Result<()> {
    let s = lock(store);
    let mut now = s.space_local()?;
    if now.trust != local.trust {
        // Linked again, or turned off, meanwhile.
        return Ok(());
    }
    let stamp = |doc: &Tables, key: &str| {
        let (table, gid) = key.split_once('/')?;
        Some(doc.get(table)?.get(gid)?.s.clone())
    };
    now.base
        .retain(|key, _| stamp(&now.doc, key) != stamp(&local.doc, key));
    let rows = |doc: &Tables| doc.values().map(|t| t.len()).sum::<usize>();
    now.unpushed = rows(&now.doc) != rows(&local.doc)
        || now.doc.iter().any(|(table, rows)| {
            let ours = local.doc.get(table);
            rows.iter()
                .any(|(gid, r)| ours.and_then(|o| o.get(gid)).is_none_or(|o| o.s != r.s))
        });
    now.trust = trust;
    now.last_copy = b64(&sealed.to_bytes());
    now.leftover = leftover;
    learn(&mut now.seen, devices);
    now.recovery_changed |= phrased;
    s.set_space_local(&now)?;
    Ok(())
}

/// Merges `opened` with this store, puts in what came from other devices
/// and keeps the merged state in one transaction, then writes the result
/// when it holds something the space doesn't (or this device is new to
/// it, or due to mark itself as seen, or the key must change).
#[allow(clippy::too_many_arguments)]
async fn settle(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    secrets: &[(String, String)],
    me: &Me,
    home: Option<&str>,
    opened: Opened,
    mut local: Local,
) -> Result<Report> {
    let Opened {
        space: mut remote,
        mut ids,
        mut stale,
        seen,
        floor,
        replace,
        unlinked,
        phrased,
        refused,
        trust,
        rotate,
        sealed,
        joining,
        rewrite,
        left,
        ..
    } = opened;
    let now_ms = space_merge::now_ms();
    let server_now_ms = t.server_now().map(|s| s.saturating_mul(1000));
    let effective_now_ms = server_now_ms.unwrap_or(now_ms);
    let digest = digest_for(me);
    let limit = effective_now_ms + space_merge::MAX_SKEW;
    // What this device stamped by a clock of its own that the server says
    // runs ahead comes back to now. Stamps other devices wrote so stay as
    // they are: they count for their rows, and a change here goes after
    // them.
    space_merge::clamp_own(&mut local.doc, &remote.content.tables, &me.device.id, limit);
    if local.clock.t > limit {
        local.clock.t = limit;
    }
    // Written so since this device last looked.
    let ahead = remote.content.tables.iter().any(|(table, rows)| {
        let known = local.doc.get(table);
        rows.iter().any(|(gid, r)| {
            r.s.t > limit && known.and_then(|k| k.get(gid)).is_none_or(|k| k.s.t < r.s.t)
        })
    });
    let now = t.server_now().unwrap_or_else(space::now);
    let skew_secs = space_merge::MAX_SKEW / 1000;
    // `updated_at` is the last write time, not the current clock: an old
    // space that hasn't been written recently is normal, whereas a write
    // significantly in the future indicates clock skew between devices.
    let clock_skew = ahead
        || server_now_ms.is_some_and(|s| (now_ms - s).abs() > space_merge::MAX_SKEW)
        || (remote.content.updated_at > 0 && remote.content.updated_at > space::now() + skew_secs);
    // Tombstones are kept for a while whatever a copy says: a horizon past
    // that comes from a clock that ran ahead, and would take rows for
    // removed that never were.
    remote.content.horizon = remote
        .content
        .horizon
        .min(effective_now_ms - space_merge::TOMBSTONE_MIN);
    local.observe(&remote.content.tables, limit);
    // Away since before the horizon: older rows the space no longer has
    // were removed, their tombstones gone.
    let stale_before = (local.started && local.last_merge < remote.content.horizon)
        .then_some(remote.content.horizon);
    // Held until what came in is kept: nothing changes here in between.
    let (applied, kept, horizon, outdated, rotated, mut next) = {
        let mut here = lock(store);
        here.space_scan(
            &mut local,
            secrets,
            &digest,
            &me.device.id,
            effective_now_ms,
            Some(&remote.content.tables),
            stale_before,
        )?;
        hydrate(&mut local.doc, &remote.content.tables);
        let mut merged = local.doc.clone();
        let won = space_merge::merge(&mut merged, &remote.content.tables);
        // What changed here in those rows lost to the space's version: there
        // is nothing left to tell from what they were.
        for (table, gid) in &won {
            local.base.remove(&Local::key(table, gid));
        }
        let horizon = space_merge::horizon(
            remote.content.devices.iter().map(|d| d.last_seen),
            effective_now_ms,
        )
        .max(remote.content.horizon);
        let mut kept = merged.clone();
        space_merge::compact(&mut kept, horizon);
        let outdated = remote.content.schema > SCHEMA;
        // A device that left or was unlinked may know the key and the phrase:
        // new ones, before anything is written with them.
        let rotated = rotate && !outdated;
        // Trusted once the copy that says so is in the folder: one that can't
        // be written leaves no entry behind, and the next round makes its own.
        let mut next = trust.clone();
        if rotated {
            remote.rotate();
            let phrase = entry(
                &next,
                Op::Phrase {
                    recovery: remote.content.recovery_sign(),
                },
                me,
            );
            next.push(phrase);
        }
        // Until the merged copy is written, those it is made of are still
        // read: a round that stops here starts from them again.
        local.trust = trust;
        local.trust.generation = floor;
        local.started = true;
        local.last_merge = effective_now_ms;
        local.refused = refused;
        for (id, at) in seen {
            let known = local.seen.entry(id).or_insert(at);
            *known = at.max(*known);
        }
        // Listed in this copy or not, and of those that went too: one may be
        // linked again.
        let state = local.trust.state();
        local
            .seen
            .retain(|id, _| state.members.contains_key(id) || state.removed.contains(id));
        local.outdated = outdated;
        local.conflict.clear();
        local.identity_lost = false;
        local.clock_skew = clock_skew;
        local.recovery_changed |= phrased;
        local.unlinked.clear();
        // The first device to change the key after a device turned sync off
        // asks for the passwords it knew, as after an unlink: it may have been
        // stolen, and turned off by whoever has it. So does one that unlinked
        // another and never got the answer.
        let mut gone = if rotated { left } else { Vec::new() };
        gone.extend(unlinked);
        if !gone.is_empty() {
            let exposed = passwords_in(&remote);
            if !exposed.is_empty() {
                local.exposed = exposed;
                local.exposed_device = gone.join(", ");
            }
        }
        if let Some(s) = &sealed {
            local.last_copy = b64(&s.to_bytes());
        }
        // What those copies held is kept here with this round: should it end
        // before they go, they are no warning next time.
        local.leftover.append(&mut stale);
        local.doc = kept.clone();
        // What came in and what this device now knows of the space, together:
        // a crash after this never takes merged rows for changes made here.
        let applied = here.space_apply(&mut local, &merged, &won, home, &digest)?;
        (applied, kept, horizon, outdated, rotated, next)
    };
    let rows = writable(&kept);
    let differs = !space_merge::same(&rows, &remote.content.tables);
    let stale_seen = remote
        .content
        .devices
        .iter()
        .find(|d| d.id == me.device.id)
        .is_none_or(|d| now - d.last_seen >= TOUCH_EVERY);
    let pushed = !outdated
        && (joining
            || differs
            || stale_seen
            || replace
            || remote.converted()
            || rotated
            || rewrite);
    if pushed {
        remote.content.tables = rows;
        remote.content.generation = next_generation(&next, &remote)?;
        remote.content.horizon = horizon;
        remote.content.format = FORMAT;
        remote.content.schema = SCHEMA;
        remote.content.updated_at = now;
        remote.content.updated_by.clone_from(&me.device.id);
        ids.append(&mut local.leftover.clone());
        let (sealed, leftover) = put(t, &mut remote, me, &next, &local.seen, ids).await?;
        next.generation = remote.content.generation;
        wrote(
            store,
            &local,
            next,
            &sealed,
            &remote.content.devices,
            leftover,
            rotated,
        )?;
        local.recovery_changed |= rotated;
    } else if !outdated {
        // Nothing to write: copies that hold nothing more only go.
        let leftover = drop_notes(t, local.leftover.clone()).await;
        if leftover != local.leftover {
            let s = lock(store);
            let mut now = s.space_local()?;
            // Not if it was linked again, or turned off, meanwhile.
            if now.trust == local.trust {
                now.leftover = leftover;
                s.set_space_local(&now)?;
            }
        }
    }
    Ok(Report {
        space: remote,
        pushed,
        applied,
        outdated,
        refused,
        recovery_changed: local.recovery_changed,
        requests: Vec::new(),
        clock_skew,
    })
}

/// One sync round: merges this device's changes and the other devices',
/// row by row, and writes the result when the space lacks something.
/// `secrets` are this device's passwords, by account address (or
/// `secret:calendar-<id>` / `secret:contacts-<id>`); `home` the address
/// whose mailbox holds the space, which is never removed by a round.
///
/// When the folder holds only copies this device refuses (older ones put
/// back, or copies from an unlinked device), it records the refusal and
/// returns [SyncError::Rollback] without overwriting the folder. When the
/// folder holds no copy at all, this device's own is written again
/// ([put_back]).
///
/// A folder the space was moved from ends the round ([Round::Moved]), also
/// when it holds a copy: one a device that was still reading it wrote
/// right after the move.
pub async fn round(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    home: Option<&str>,
) -> Result<Round> {
    round_in(t, store, secrets, me, home, true).await
}

/// [round], staying in this mailbox when it holds a copy of the space,
/// whatever a note says: for one that leads to no space this device takes
/// (left by an earlier move, with a space made here since).
pub async fn round_here(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    home: Option<&str>,
) -> Result<Round> {
    round_in(t, store, secrets, me, home, false).await
}

/// What a mailbox a note leads to holds for this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Follow {
    /// A copy of the space this device takes, or one that says, with
    /// proof, that this device was unlinked or must be linked again.
    Here,
    /// Another note: the space went on to this address's mailbox.
    Moved(String),
    /// No space this device can go on with. It must not write there: the
    /// mailbox may hold somebody else's.
    No,
}

/// Whether this device can go on with the space in `t`, where a note says
/// it was moved. Nothing is taken in or written.
pub async fn follows(t: &mut impl Transport, store: &Mutex<Store>, me: &Me) -> Result<Follow> {
    let notes = t.notes().await?;
    let mut local = lock(store).space_local()?;
    let notes = current(notes, &mut local);
    if let Some(to) = moved_to(&notes) {
        return Ok(Follow::Moved(to));
    }
    Ok(match open_notes(&notes, me, &local, now_ms(t)) {
        Ok(opened) if !opened.rewrite => Follow::Here,
        // Only copies by a device that turned sync off after moving it, whose
        // leaving this one learns here; or the one it was moved with, while
        // others still wrote in the old mailbox.
        Ok(opened) if (!opened.left.is_empty() || opened.late) && opened.refused == 0 => {
            Follow::Here
        }
        Err(SyncError::Unlinked(_) | SyncError::Conflict(_)) => Follow::Here,
        _ => Follow::No,
    })
}

async fn round_in(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    home: Option<&str>,
    follow: bool,
) -> Result<Round> {
    if !lock(store).space_local()?.trust.verified() {
        return Ok(Round::Unverified);
    }
    let notes = t.notes().await?;
    // Read once the folder answered: what changed here while it was waited
    // for (this device linked again, an account the person decided on) is
    // what the round goes by, and never written over with what was before.
    let mut local = lock(store).space_local()?;
    if !local.trust.verified() {
        return Ok(Round::Unverified);
    }
    let notes = current(notes, &mut local);
    if let Some(to) = moved_to(&notes) {
        let copies = notes.iter().any(|(_, n)| matches!(n, Note::Space(_)));
        if follow || !copies {
            return Ok(Round::Moved(to));
        }
    }
    let opened = match open_notes(&notes, me, &local, now_ms(t)) {
        Err(SyncError::Unlinked(by)) => {
            local.unlinked.clone_from(&by);
            save(store, &local, me)?;
            return Ok(Round::Unlinked(by));
        }
        Err(SyncError::IdentityLost) => {
            local.identity_lost = true;
            save(store, &local, me)?;
            return Ok(Round::IdentityLost);
        }
        Err(SyncError::Space(SpaceError::Newer)) => return Ok(Round::Newer),
        Err(SyncError::NoSpace) => put_back(&local, me).ok_or(SyncError::NoSpace)?,
        Err(SyncError::Rollback) => {
            // Never overwrite the space with an old cached copy when the
            // folder cannot be opened: record the refusal and stop.
            local.refused = local.refused.max(1);
            save(store, &local, me)?;
            return Err(SyncError::Rollback);
        }
        Err(SyncError::Conflict(ids)) => {
            local.conflict.clone_from(&ids);
            save(store, &local, me)?;
            return Ok(Round::Conflict(ids));
        }
        r => r?,
    };
    let mut waiting_asks = waiting(notes, t.server_now());
    waiting_asks.retain(|r| !r.qr());
    let mut report = settle(t, store, &secrets, me, home, opened, local).await?;
    report.requests = waiting_asks;
    Ok(Round::Done(Box::new(report)))
}

/// Confirms that secrets applied from the space were durably written to
/// this device's keychain. Each `(gid, digest)` pair matches the pending
/// digest stored by `space_apply`; mismatched digests are ignored so a
/// stale confirmation never clears a newer pending secret.
pub fn confirm_secrets(store: &Mutex<Store>, confirmed: &[(String, String)]) -> Result<()> {
    if confirmed.is_empty() {
        return Ok(());
    }
    let s = lock(store);
    let mut local = s.space_local()?;
    let mut changed = false;
    for (gid, digest) in confirmed {
        if local.pending_secrets.get(gid) == Some(digest) {
            local.pending_secrets.remove(gid);
            local.here.insert(Local::key(SECRETS, gid));
            changed = true;
        }
    }
    if changed {
        s.set_space_local(&local)?;
    }
    Ok(())
}

/// Clears a pending secret for `gid` when the person explicitly sets a
/// new local password for that account/calendar/address book, so the new
/// password can sync out on the next scan.
pub fn clear_pending_secret(store: &Mutex<Store>, gid: &str) -> Result<()> {
    let s = lock(store);
    let mut local = s.space_local()?;
    let before = local.pending_secrets.len();
    let prefix = format!("{gid}:");
    local
        .pending_secrets
        .retain(|k, _| k != gid && !k.starts_with(&prefix));
    if local.pending_secrets.len() != before {
        s.set_space_local(&local)?;
    }
    Ok(())
}

/// Whether this device changed something the space doesn't have yet,
/// without going to the server. Stamps the changes as it finds them, so
/// they are ordered by when they were made, not by when a round ran.
pub fn dirty(store: &Mutex<Store>, secrets: &[(String, String)], me: &Me) -> Result<bool> {
    let mut s = lock(store);
    let mut local = s.space_local()?;
    if !local.started {
        return Ok(true);
    }
    let digest = digest_for(me);
    s.space_scan(
        &mut local,
        secrets,
        &digest,
        &me.device.id,
        space_merge::now_ms(),
        None,
        None,
    )?;
    strip(&mut local.doc, &digest);
    s.set_space_local(&local)?;
    Ok(local.unpushed)
}

/// What this device last knew of the space: a removal waiting for the
/// person, an older copy refused, a newer version's space.
pub fn state(store: &Mutex<Store>) -> Result<Local> {
    Ok(lock(store).space_local()?)
}

/// The person saw the recovery phrase that a merge changed.
pub fn recovery_seen(store: &Mutex<Store>) -> Result<()> {
    let s = lock(store);
    let mut local = s.space_local()?;
    if local.recovery_changed {
        local.recovery_changed = false;
        s.set_space_local(&local)?;
    }
    Ok(())
}

/// The person changed the passwords an unlinked device knew.
pub fn exposed_done(store: &Mutex<Store>) -> Result<()> {
    let s = lock(store);
    let mut local = s.space_local()?;
    if !local.exposed.is_empty() {
        local.exposed.clear();
        local.exposed_device.clear();
        s.set_space_local(&local)?;
    }
    Ok(())
}

/// The person confirmed removing an account another device removed: the
/// next round lists it in [Applied::remove]. Refused, as
/// [StoreError::Unsent](crate::StoreError::Unsent), while mail written in
/// it hasn't gone: the account waits on, for the person to send or delete
/// it.
pub fn confirm_removal(store: &Mutex<Store>, account: crate::AccountId) -> Result<()> {
    let s = lock(store);
    let Some(gid) = s.account_gid(account)? else {
        return Ok(());
    };
    let mut local = s.space_local()?;
    if !local.held.contains_key(&gid) {
        return Ok(());
    }
    let (outbox, drafts) = s.unsent(account)?;
    if outbox + drafts > 0 {
        return Err(crate::StoreError::Unsent { outbox, drafts }.into());
    }
    if local.held.remove(&gid).is_some() {
        local.removing.insert(gid.clone());
        local.confirmed.insert(gid);
        s.set_space_local(&local)?;
    }
    Ok(())
}

/// The person keeps an account another device removed: it is written
/// again, with its rows, and comes back on the other devices.
pub fn keep_account(store: &Mutex<Store>, account: crate::AccountId) -> Result<()> {
    let s = lock(store);
    let Some(gid) = s.account_gid(account)? else {
        return Ok(());
    };
    let mut local = s.space_local()?;
    if let Some(rows) = local.held.remove(&gid) {
        // Forgotten rows are new on the next look: stamped, they win.
        for key in rows
            .iter()
            .cloned()
            .chain([Local::key("account", &gid), Local::key(SECRETS, &gid)])
        {
            local.here.remove(&key);
            // Their removal stays, for the new stamp to come after it.
            if let Some((t, g)) = key.split_once('/') {
                if let Some(table) = local.doc.get_mut(t) {
                    if table.get(g).is_some_and(|r| !r.del) {
                        table.remove(g);
                    }
                }
            }
        }
        local.unpushed = true;
        s.set_space_local(&local)?;
    }
    Ok(())
}

/// Turns sync on: a new space with this device's store, its log beginning
/// with this device. Returns the recovery key (to be shown once) and the
/// space itself.
///
/// Unless `overwrite` is true, refuses with [SyncError::Taken] if the
/// mailbox already holds a space, so a second device never silently wipes
/// an existing space.
pub async fn create(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    overwrite: bool,
) -> Result<(Key, Space)> {
    let existing = t.notes().await?;
    if !overwrite && newest(&existing).is_some() {
        return Err(SyncError::Taken);
    }
    // With the note an earlier space left when it moved on: this one is here.
    let older: Ids = existing
        .into_iter()
        .filter(|(_, n)| matches!(n, Note::Space(_) | Note::Moved(_)))
        .map(|(id, n)| (id, n.digest()))
        .collect();
    let digest = digest_for(me);
    let mut local = {
        let s = lock(store);
        s.space_forget()?;
        s.space_local()?
    };
    let now_s = t.server_now().unwrap_or_else(space::now);
    let now_ms = t
        .server_now()
        .map(|s| s.saturating_mul(1000))
        .unwrap_or_else(space_merge::now_ms);
    lock(store).space_scan(
        &mut local,
        &secrets,
        &digest,
        &me.device.id,
        now_ms,
        None,
        None,
    )?;
    let (mut space, recovery) = Space::create(
        &device(me),
        &me.secret,
        space::Content {
            generation: 1,
            updated_at: now_s,
            updated_by: me.device.id.clone(),
            tables: writable(&local.doc),
            ..Default::default()
        },
    );
    let root = space.content.log[0].id();
    let trust = Trust::from_log(space.content.log.clone(), &root, 1);
    let (sealed, leftover) = put(t, &mut space, me, &trust, &local.seen, older).await?;
    local.leftover = leftover;
    local.started = true;
    local.unpushed = false;
    local.last_merge = now_ms;
    local.trust = trust;
    local.last_copy = b64(&sealed.to_bytes());
    learn(&mut local.seen, &space.content.devices);
    save(store, &local, me)?;
    Ok((recovery, space))
}

/// Where the space went when it left this mailbox, if it did.
fn moved_to(notes: &[(String, Note)]) -> Option<String> {
    notes.iter().rev().find_map(|(_, n)| match n {
        Note::Moved(email) => Some(email.clone()),
        _ => None,
    })
}

/// Moves the space from one mailbox to another: the same space, key and
/// devices, so nobody pairs again. The old folder keeps only a note with
/// the new address (`to_mailbox`), for the other devices to follow.
pub async fn relocate(
    from: &mut impl Transport,
    to: &mut impl Transport,
    to_mailbox: &str,
    store: &Mutex<Store>,
    me: &Me,
) -> Result<Space> {
    let mut local = lock(store).space_local()?;
    let opened = open_checked(from, me, &mut local).await?;
    let mut space = opened.space;
    let there = to.notes().await?;
    if let Some(sealed) = newest(&there) {
        if Space::open_as(sealed, &me.device.id, &me.secret).is_err() {
            return Err(SyncError::Taken);
        }
    }
    // What an earlier stay left there (an old copy, a note it moved on).
    let stale: Vec<String> = there.into_iter().map(|(id, _)| id).collect();
    to.remove(&stale).await?;
    space.content.generation = next_generation(&opened.trust, &space)?;
    let (sealed, _) = put(to, &mut space, me, &opened.trust, &local.seen, Ids::new()).await?;
    let old: Ids = from
        .notes()
        .await?
        .into_iter()
        .map(|(id, n)| (id, n.digest()))
        .collect();
    from.put(&Note::Moved(to_mailbox.to_owned())).await?;
    // The note is what counts there: what it leaves behind is not read.
    drop_notes(from, old).await;
    let mut local = lock(store).space_local()?;
    local.leftover.clear();
    local.trust = opened.trust;
    local.trust.generation = space.content.generation;
    local.last_copy = b64(&sealed.to_bytes());
    learn(&mut local.seen, &space.content.devices);
    save(store, &local, me)?;
    Ok(space)
}

/// On the new device: posts a pairing request with `code` and returns
/// what waits for the answer.
pub async fn request(t: &mut impl Transport, code: &str, me: &Me) -> Result<Pairing> {
    post(t, space::pair_start(code, &device(me))).await
}

/// [request] with a scanned invite's code: the device that showed it
/// answers on its own.
pub async fn request_qr(t: &mut impl Transport, code: &str, me: &Me) -> Result<Pairing> {
    post(t, space::pair_start_qr(code, &device(me))).await
}

async fn post(t: &mut impl Transport, pairing: Pairing) -> Result<Pairing> {
    t.put(&Note::Request(pairing.request.clone())).await?;
    Ok(pairing)
}

/// On the new device: looks once for the answer to `pairing`. Some(key)
/// when it came, None while it hasn't. Uses lightweight header-filtered
/// pairing notes when supported.
pub async fn answer(t: &mut impl Transport, pairing: &Pairing) -> Result<Option<PairAnswer>> {
    let id = &pairing.request.id;
    for (_, note) in t.request_notes().await? {
        match note {
            Note::Answer(a) if &a.request == id => return Ok(Some(a)),
            Note::Refused(r) if &r == id => return Err(SyncError::Refused),
            _ => {}
        }
    }
    if pairing.request.expired(space::now()) {
        return Err(SyncError::Expired);
    }
    Ok(None)
}

/// On the new device: polls until the approving device answers (or
/// refuses, or the request expires). Safe to cancel before it returns;
/// once an answer arrives, pass it to [finish_join] which runs to
/// completion without mid-apply cancellation.
pub async fn wait_answer(
    t: &mut impl Transport,
    pairing: &Pairing,
    every: Duration,
) -> Result<PairAnswer> {
    loop {
        if let Some(a) = answer(t, pairing).await? {
            return Ok(a);
        }
        tokio::time::sleep(every).await;
    }
}

/// On the new device: applies an approved pairing answer to the local
/// store and joins the space. Must not be cancelled mid-way once started.
#[allow(clippy::too_many_arguments)]
pub async fn finish_join(
    t: &mut impl Transport,
    pairing: Pairing,
    answer: PairAnswer,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    home: Option<&str>,
) -> Result<Report> {
    let request = pairing.request.id.clone();
    let answered = pairing.finish(&answer)?;
    let key = answered.key()?;
    // The entry must add this very device, by the device that answered:
    // the request travelled in the clear, and its keys could have been
    // swapped on the way.
    // Without an entry, the log handed over must list this very device
    // already ([space_trust::judge] checks it).
    let member = Member::of(&device(me));
    let mine = Op::Add {
        device: member.clone(),
    };
    if let Some(e) = &answered.entry {
        if e.by != answered.by || e.op != mine {
            return Err(SpaceError::Code.into());
        }
    }
    let notes = t.notes().await?;
    let opened = open_copies(
        &notes,
        &Trust::default(),
        Opener::Key(&key),
        Anchor::Paired {
            log: &answered.log,
            entry: answered.entry.as_ref(),
            device: &member,
        },
        None,
        &BTreeMap::new(),
        now_ms(t),
    )?;
    let report = start(t, store, &secrets, me, home, opened, None).await?;
    let _ = clean_pairing(t, &request).await;
    Ok(report)
}

/// On the new device: waits for the answer, then takes the space in from
/// the log the approving device handed over, with its entry adding this
/// device. `secrets` are the passwords it has (the mailbox it signed in
/// to).
#[allow(clippy::too_many_arguments)]
pub async fn join(
    t: &mut impl Transport,
    pairing: Pairing,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    home: Option<&str>,
    every: Duration,
) -> Result<Report> {
    let answer = wait_answer(t, &pairing, every).await?;
    finish_join(t, pairing, answer, store, secrets, me, home).await
}

/// On a new device with the recovery phrase in place of a code: the
/// phrase in force adds it to the log. A space from an older build (no
/// log) begins one here: the phrase is what makes it trustworthy.
pub async fn recover(
    t: &mut impl Transport,
    phrase: &str,
    store: &Mutex<Store>,
    secrets: Vec<(String, String)>,
    me: &Me,
    home: Option<&str>,
) -> Result<Report> {
    let recovery = Key::from_phrase(phrase)?;
    let notes = t.notes().await?;
    if !notes.iter().any(|(_, n)| matches!(n, Note::Space(_))) {
        return Err(SyncError::NoSpace);
    }
    let public = space::sign_public(&space::recovery_signer(&recovery));
    let opened = open_copies(
        &notes,
        &Trust::default(),
        Opener::Recovery(&recovery),
        Anchor::Phrase(&public),
        None,
        &BTreeMap::new(),
        now_ms(t),
    )?;
    start(t, store, &secrets, me, home, opened, Some(&recovery)).await
}

/// A device joins: what it held before stays, and joins the space beside
/// what the space has (which wins where both have the same row).
#[allow(clippy::too_many_arguments)]
async fn start(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    secrets: &[(String, String)],
    me: &Me,
    home: Option<&str>,
    mut opened: Opened,
    phrase: Option<&Key>,
) -> Result<Report> {
    let dev = device(me);
    if opened.convert {
        let recovery = phrase.ok_or(SpaceError::Sealed)?;
        opened.space.content.recovery = recovery.to_hex();
        let genesis = Entry::new(
            Vec::new(),
            Op::Genesis {
                device: Member::of(&dev),
                recovery: space::sign_public(&space::recovery_signer(recovery)),
            },
            &me.device.id,
            &me.secret,
        );
        let root = genesis.id();
        opened.trust = Trust::from_log(vec![genesis], &root, 0);
        // The older build's devices come back one by one, each confirmed
        // with the phrase or a code.
        opened.space.content.devices.clear();
    } else if let Some(recovery) = phrase {
        let add = Entry::new(
            opened.trust.state().heads,
            Op::Add {
                device: Member::of(&dev),
            },
            space::RECOVERY,
            &space::recovery_signer(recovery),
        );
        opened.trust.push(add);
    }
    opened.members = opened.trust.state().members;
    if opened.members.get(&me.device.id) != Some(&Member::of(&dev)) {
        return Err(if phrase.is_some() {
            SpaceError::Sealed
        } else {
            SpaceError::NotLinked
        }
        .into());
    }
    lock(store).space_forget()?;
    opened.space.link(&dev);
    opened.joining = true;
    settle(t, store, secrets, me, home, opened, Local::default()).await
}

/// On a linked device: the pairing requests still waiting, newest first.
/// Requests made with a QR invite are left out: nobody types their code.
/// Uses lightweight header-filtered pairing notes when the transport
/// supports it.
pub async fn requests(t: &mut impl Transport) -> Result<Vec<PairRequest>> {
    let server_now = t.server_now();
    let mut waiting = waiting(t.request_notes().await?, server_now);
    waiting.retain(|r| !r.qr());
    Ok(waiting)
}

/// The space as this device's trust allows, to hand a new device: the
/// content key, and the log to start from.
async fn to_hand_over(t: &mut impl Transport, store: &Mutex<Store>, me: &Me) -> Result<Opened> {
    let mut local = lock(store).space_local()?;
    open_checked(t, me, &mut local).await
}

/// This device's answer to `request` with `code`: the content key, its
/// signed entry adding the device that asked, and the log it trusts. A
/// device the log lists already, with the same keys, is being linked again
/// (after a stop, say): adding it again wouldn't count, so the log alone
/// goes, and it starts from that.
fn answer_with(opened: &Opened, request: &PairRequest, code: &str, me: &Me) -> PairAnswer {
    let asking = Member::of(&request.device);
    let add = (opened.members.get(&asking.id) != Some(&asking))
        .then(|| entry(&opened.trust, Op::Add { device: asking }, me));
    space::pair_answer(
        code,
        request,
        &device(me),
        opened.space.content_key(),
        add,
        opened.trust.log.clone(),
    )
}

/// On the linked device showing QR invites: answers every request made
/// with one of `codes`, the invites it showed lately, each with its own.
/// Requests naming another invite are left alone. A request that lies
/// about its invite gets an answer only the code's holder could open, so
/// there is nothing to check first. Returns the names of the devices
/// answered.
pub async fn answer_invite(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    codes: &[String],
    me: &Me,
) -> Result<Vec<String>> {
    let server_now = t.server_now();
    let notes = t.request_notes().await?;
    let asking: Vec<(PairRequest, &String)> = waiting(notes, server_now)
        .into_iter()
        .filter_map(|r| {
            let tag = r.invite.as_deref()?;
            let code = codes.iter().find(|c| space::invite_tag(c) == tag)?;
            Some((r, code))
        })
        .collect();
    if asking.is_empty() {
        return Ok(Vec::new());
    }
    let opened = to_hand_over(t, store, me).await?;
    let mut names = Vec::new();
    for (r, code) in asking {
        t.put(&Note::Answer(answer_with(&opened, &r, code, me)))
            .await?;
        names.push(r.device.name);
    }
    Ok(names)
}

/// The requests among `notes` still waiting, newest first. Uses server
/// timestamps when present so clock skew on the requesting device does
/// not prematurely expire its request.
fn waiting(notes: Vec<(String, Note)>, server_now: Option<i64>) -> Vec<PairRequest> {
    let done: Vec<String> = notes
        .iter()
        .filter_map(|(_, n)| match n {
            Note::Answer(a) => Some(a.request.clone()),
            Note::Refused(r) => Some(r.clone()),
            _ => None,
        })
        .collect();
    let now = server_now.unwrap_or_else(space::now);
    let mut waiting: Vec<PairRequest> = notes
        .into_iter()
        .filter_map(|(_, n)| match n {
            Note::Request(r) if !done.contains(&r.id) && !r.expired_at(now) => Some(r),
            _ => None,
        })
        .collect();
    waiting.reverse();
    waiting
}

/// On a linked device: approves the request `id`, still waiting, with the
/// code the person typed, and adds the device that asked to the log.
pub async fn approve_waiting(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    id: &str,
    code: &str,
    me: &Me,
) -> Result<()> {
    let server_now = t.server_now();
    let request = waiting(t.request_notes().await?, server_now)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or(SyncError::Expired)?;
    approve(t, store, &request, code, me).await
}

/// On a linked device: approves a request with the code the person typed.
pub async fn approve(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    request: &PairRequest,
    code: &str,
    me: &Me,
) -> Result<()> {
    let opened = to_hand_over(t, store, me).await?;
    t.put(&Note::Answer(answer_with(&opened, request, code, me)))
        .await?;
    Ok(())
}

/// On a linked device: "Not me".
pub async fn refuse(t: &mut impl Transport, request: &str) -> Result<()> {
    t.put(&Note::Refused(request.to_owned())).await?;
    Ok(())
}

/// After an unlink: the new recovery key, and the addresses whose
/// passwords the unlinked device had. A new content key keeps it out of
/// the space, but it still knows them: they should be changed, the
/// mailbox that holds the space first (until then the device can still
/// write to its folder).
pub struct Unlinked {
    pub recovery: Key,
    pub exposed: Vec<String>,
    pub space: Space,
}

impl std::fmt::Debug for Unlinked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Unlinked")
            .field("exposed", &self.exposed)
            .finish_non_exhaustive()
    }
}

/// The addresses of the accounts whose passwords `space` carries
/// (including separate address-book sign-ins tied to an account).
pub fn passwords_in(space: &Space) -> Vec<String> {
    let t = &space.content.tables;
    let mut out: Vec<String> = t
        .get(SECRETS)
        .into_iter()
        .flatten()
        .filter(|(_, r)| !r.del && r.v.get("for").and_then(|v| v.as_str()) != Some("calendar"))
        .filter_map(|(gid, _)| {
            let agid = space_merge::secret_owner(gid);
            let a = t.get("account")?.get(agid).filter(|r| !r.del)?;
            Some(a.v.get("email")?.as_str()?.to_owned())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Unlinks a device: a signed log entry removing it, a new content key
/// and recovery phrase (and the entry naming the new phrase). Devices &
/// sync keeps asking for the passwords it knew to be changed until the
/// person says they were ([exposed_done]).
pub async fn unlink(
    t: &mut impl Transport,
    store: &Mutex<Store>,
    device_id: &str,
    me: &Me,
) -> Result<Unlinked> {
    let mut local = lock(store).space_local()?;
    let opened = open_checked(t, me, &mut local).await?;
    let mut trust = opened.trust;
    let mut space = opened.space;
    let exposed = passwords_in(&space);
    let name = space
        .content
        .devices
        .iter()
        .find(|d| d.id == device_id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    if opened.members.contains_key(device_id) && device_id != me.device.id {
        let remove = entry(
            &trust,
            Op::Remove {
                device: device_id.to_owned(),
            },
            me,
        );
        trust.push(remove);
    }
    let recovery = space.unlink(device_id);
    let phrase = entry(
        &trust,
        Op::Phrase {
            recovery: space.content.recovery_sign(),
        },
        me,
    );
    trust.push(phrase);
    space.content.generation = next_generation(&trust, &space)?;
    space.content.updated_at = space::now();
    space.content.updated_by.clone_from(&me.device.id);
    let mut older = opened.ids;
    older.append(&mut local.leftover);
    let (sealed, leftover) = put(t, &mut space, me, &trust, &local.seen, older).await?;
    trust.generation = space.content.generation;
    let mut local = lock(store).space_local()?;
    local.leftover = leftover;
    local.trust = trust;
    local.last_copy = b64(&sealed.to_bytes());
    learn(&mut local.seen, &space.content.devices);
    local.recovery_changed = false;
    if !exposed.is_empty() {
        local.exposed.clone_from(&exposed);
        local.exposed_device = name;
    }
    save(store, &local, me)?;
    Ok(Unlinked {
        recovery,
        exposed,
        space,
    })
}

/// Turns sync off on this device: it leaves with a signed log entry
/// removing itself, carried by one more copy next to the others. The first
/// remaining device that sees it changes the key and the phrase this
/// device knew. The last device deletes the space from the mailbox.
/// Returns whether it was the last.
///
/// A device that trusts nothing (an older build's, waiting to be
/// confirmed), stopped by removals that contradict each other, or whose
/// saved state is unreadable, writes nothing: it forgets the space here.
pub async fn leave(t: &mut impl Transport, store: &Mutex<Store>, me: &Me) -> Result<bool> {
    let saved = lock(store).space_local();
    let mut local = match saved {
        Ok(l) if l.trust.verified() && l.conflict.is_empty() && l.unlinked.is_empty() => l,
        Ok(_) | Err(crate::StoreError::SpaceState(_)) => {
            lock(store).space_forget()?;
            return Ok(false);
        }
        Err(e) => return Err(e.into()),
    };
    let opened = match open_checked(t, me, &mut local).await {
        Ok(o) => o,
        Err(
            SyncError::Conflict(_)
            | SyncError::Unlinked(_)
            | SyncError::Space(SpaceError::NotLinked),
        ) => {
            lock(store).space_forget()?;
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let mut trust = opened.trust;
    let mut space = opened.space;
    let mut others = opened.members.clone();
    others.remove(&me.device.id);
    let last = others.is_empty();
    if last {
        let all: Vec<String> = t.notes().await?.into_iter().map(|(id, _)| id).collect();
        t.remove(&all).await?;
    } else {
        let gone = entry(
            &trust,
            Op::Remove {
                device: me.device.id.clone(),
            },
            me,
        );
        trust.push(gone);
        space.content.log = trust.log.clone();
        space.content.devices.retain(|d| d.id != me.device.id);
        space.content.generation = next_generation(&trust, &space)?;
        // The other copies stay: this one only carries the entry, and the
        // next device to write replaces them all.
        let sealed = space.seal_for(&me.device.id, &me.secret, &others);
        t.put(&Note::Space(sealed)).await?;
    }
    lock(store).space_forget()?;
    Ok(last)
}

/// Drops a finished pairing's notes, and any expired request.
async fn clean_pairing(t: &mut impl Transport, request: &str) -> Result<()> {
    let now = space::now();
    let gone: Vec<String> = t
        .notes()
        .await?
        .into_iter()
        .filter(|(_, n)| match n {
            Note::Request(r) => r.id == request || r.expired(now),
            Note::Answer(a) => a.request == request,
            Note::Refused(r) => r == request,
            Note::Space(_) | Note::Moved(_) => false,
        })
        .map(|(id, _)| id)
        .collect();
    t.remove(&gone).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, AccountKind, Security, Server};

    fn me() -> Me {
        let secret = Key::generate();
        Me {
            device: Device {
                id: "mac".into(),
                name: "MacBook".into(),
                kind: "laptop".into(),
                last_seen: 0,
                public: space::public_key(&secret),
                sign: space::sign_public(&secret),
            },
            secret,
        }
    }

    /// An updated build over an old build's space: it trusts nothing it
    /// finds (anyone with the mailbox could have sealed a copy for its
    /// wrap) until the recovery phrase opens it; then it is converted once,
    /// written in the new format with a log beginning here, the old copy
    /// gone, and nothing here lost or doubled.
    #[tokio::test]
    async fn the_old_format_is_converted_once_from_the_phrase() {
        let me = me();
        let store = Mutex::new(Store::open_in_memory().unwrap());
        let server = |host: &str| Server {
            host: host.into(),
            port: 993,
            security: Security::Tls,
        };
        let id = lock(&store)
            .add_account(&Account {
                id: crate::AccountId(0),
                name: "Personal".into(),
                email: "matteo@posta.it".into(),
                sender_name: String::new(),
                color: "#E0782F".into(),
                kind: AccountKind::Imap {
                    imap: server("imap.posta.it"),
                    smtp: server("smtp.posta.it"),
                    username: "matteo@posta.it".into(),
                },
            })
            .unwrap();
        lock(&store)
            .set_setting("appearance.theme", "dark")
            .unwrap();
        let key = Key::generate();
        let phrase = Key::generate();
        let old = serde_json::json!({
            "schema": 60, "updated_at": 1_760_000_000, "updated_by": "mac",
            "tables": {
                "account": [{"id": 9, "name": "Personal", "email": "matteo@posta.it",
                              "color": "#E0782F", "kind": "imap", "sender_name": ""}],
                "setting": [{"key": "appearance.theme", "value": "dark"},
                            {"key": "account.9.sign_in_alert", "value": "off"}]
            },
            "passwords": [["matteo@posta.it", "pw"]],
            "devices": [me.device], "recovery": phrase.to_hex()
        });
        let v1 = || {
            Note::Space(space::sealed_v1(
                std::slice::from_ref(&me.device),
                &key,
                &old,
                Some(&phrase),
            ))
        };
        let mut t = Memory::new();
        t.put(&v1()).await.unwrap();
        let before = t.snapshot();
        let secrets = vec![("matteo@posta.it".to_owned(), "pw".to_owned())];
        // Its own wrap opens it, but so would one anyone made: nothing is
        // taken or written.
        assert!(matches!(
            round(&mut t, &store, secrets.clone(), &me, None).await,
            Ok(Round::Unverified)
        ));
        assert_eq!(t.snapshot(), before);
        assert!(matches!(
            open(&mut t, &store, &me).await,
            Err(SyncError::Unverified)
        ));
        let r = recover(&mut t, &phrase.phrase(), &store, secrets.clone(), &me, None)
            .await
            .unwrap();
        assert!(r.pushed);
        let notes = t.snapshot();
        assert_eq!(notes.len(), 1);
        let Note::Space(s) = &notes[0].1 else {
            panic!("expected the space")
        };
        assert!(!s.is_v1());
        assert_eq!(s.readers().collect::<Vec<_>>(), ["mac"]);
        assert_eq!(lock(&store).accounts().unwrap().len(), 1);
        // The old space's setting for its account 9 is this device's own.
        assert_eq!(
            lock(&store)
                .setting(&format!("account.{}.sign_in_alert", id.0))
                .unwrap()
                .as_deref(),
            Some("off")
        );
        // The same phrase stays: other devices confirm with it.
        let opened = open(&mut t, &store, &me).await.unwrap();
        assert_eq!(opened.recovery(), Some(phrase.clone()));
        // Settled: at most one more write (columns the old space lacked,
        // filled from here), then none.
        round(&mut t, &store, secrets.clone(), &me, None)
            .await
            .unwrap();
        let Round::Done(r) = round(&mut t, &store, secrets, &me, None).await.unwrap() else {
            panic!("expected a round")
        };
        assert!(!r.pushed);
        // An old copy put back after it is left out, and goes.
        t.put(&v1()).await.unwrap();
        let Round::Done(r) = round(&mut t, &store, Vec::new(), &me, None).await.unwrap() else {
            panic!("expected a round")
        };
        assert_eq!(r.refused, 0);
        assert_eq!(t.snapshot().len(), 1);
    }

    /// Saved trust that doesn't read is an error, never a fresh start.
    #[tokio::test]
    async fn damaged_trust_is_an_error_not_an_empty_state() {
        let me = me();
        let store = Mutex::new(Store::open_in_memory().unwrap());
        let mut t = Memory::new();
        create(&mut t, &store, Vec::new(), &me, false)
            .await
            .unwrap();
        lock(&store).set_space_state_raw("{\"trust\": 7").unwrap();
        assert!(matches!(
            round(&mut t, &store, Vec::new(), &me, None).await,
            Err(SyncError::Store(crate::StoreError::SpaceState(_)))
        ));
        // Turning sync off still works: the state goes, nothing is written.
        let before = t.snapshot();
        assert!(!leave(&mut t, &store, &me).await.unwrap());
        assert_eq!(t.snapshot(), before);
        assert!(!state(&store).unwrap().trust.verified());
    }

    /// The generation never wraps around.
    #[test]
    fn the_generation_stops_counting_instead_of_wrapping() {
        let me = me();
        let (mut space, _) = Space::create(&me.device, &me.secret, space::Content::default());
        let trust = Trust {
            generation: u64::MAX,
            ..Trust::default()
        };
        assert!(matches!(
            next_generation(&trust, &space),
            Err(SyncError::Generation)
        ));
        space.content.generation = space_trust::MAX_GENERATION;
        assert!(matches!(
            next_generation(&Trust::default(), &space),
            Err(SyncError::Generation)
        ));
    }
}
