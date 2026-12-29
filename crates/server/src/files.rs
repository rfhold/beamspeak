//! Files that belong to messages. They come encrypted and stay so. A record in
//! the store says what each is for, and a folder has the files themselves.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, FILE_PIECE_BYTES, MAX_FILE_BYTES, MAX_FILES, sealed_file_bytes};
use beamspeak_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::time::interval;

use crate::access::User;
use crate::connection::{Refusal, now_ms, refuse};
use crate::people::is_inbox;
use crate::talk::{Talker, or_unsaved};
use crate::{Config, Shared, hex};

/// How long uploads stay without a message, and files of messages that are not
/// kept.
const UNSENT_MS: i64 = 60 * 60 * 1000;
const SWEEP: Duration = Duration::from_secs(5 * 60);
/// Two full messages, each file with a preview.
const MAX_UNSENT: usize = 4 * MAX_FILES;
/// Of all that someone reported. After that, reports come without files.
const MAX_REPORTED: usize = 100;
/// Even the smallest take this much of the space, as each has to be remembered.
const LEAST_BYTES: u64 = 64 * 1024;
/// How long saving a message may take.
const SENDING_MS: i64 = 60 * 1000;
const MAX_NAME: usize = 255;
const MAX_MEDIA_TYPE: usize = 100;

pub type Id = [u8; 16];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    scope: String,
    /// Who uploads it.
    user: User,
    /// Encrypted, in bytes.
    size: u64,
    state: State,
    /// When it came to be in that state.
    time_ms: i64,
    /// A copy for those who got a report.
    #[serde(default)]
    is_report: bool,
    /// Backups leave the files themselves out.
    #[serde(skip)]
    is_missing: bool,
}

impl Record {
    /// How much of the space it takes.
    fn takes(&self) -> u64 {
        match self.is_report || self.is_missing {
            true => 0,
            false => self.size.max(LEAST_BYTES),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum State {
    Upload,
    /// Its message is being saved. Stays like this only if that was interrupted.
    Sending,
    /// It belongs to the message with this number.
    Sent(u64),
    /// Nobody keeps its message.
    Brief,
}

pub struct Files {
    folder: PathBuf,
    store: Store,
    records: Mutex<HashMap<Id, Record>>,
}

fn parse_id(id: &[u8]) -> Result<Id, Refusal> {
    match id.try_into() {
        Ok(id) => Ok(id),
        Err(_) => refuse("invalid_file", "that is not the id of a file"),
    }
}

fn read_id(text: &str) -> Option<Id> {
    let is_hex = text.len() == 32 && text.bytes().all(|it| it.is_ascii_hexdigit());
    let number = is_hex.then(|| u128::from_str_radix(text, 16).ok())?;
    number.map(u128::to_be_bytes)
}

fn key(id: &Id) -> String {
    format!("file.{}", hex(id))
}

fn gone<T>() -> Result<T, Refusal> {
    refuse("unknown_file", "that file is not there any more")
}

fn or_failed<T>(result: Result<T>) -> Result<T, Refusal> {
    result.or_else(|err| {
        eprintln!("cannot use the files: {err:#}");
        refuse("not_saved", "the server cannot reach its files")
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T> {
    Ok(tokio::task::spawn_blocking(work).await??)
}

fn delete(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

impl Files {
    pub async fn open(folder: PathBuf, store: Store) -> Result<Self> {
        std::fs::create_dir_all(&folder).with_context(|| folder.display().to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
        }
        let mut records = HashMap::new();
        for key in store.keys("file").await? {
            let id = key.strip_prefix("file.").and_then(read_id);
            let id = id.with_context(|| format!("{key} is of no file"))?;
            if let Some(entry) = store.get(&key).await? {
                let mut record: Record = serde_json::from_slice(&entry.value).context(key)?;
                record.is_missing =
                    record.state != State::Upload && !folder.join(hex(&id)).exists();
                records.insert(id, record);
            }
        }
        // Records come first and go last, so these are left from before the
        // store was replaced by an older one.
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let id = entry.file_name().to_str().and_then(read_id);
            if id.is_some_and(|it| !records.contains_key(&it)) {
                delete(&entry.path())?;
            }
        }
        Ok(Self {
            folder,
            store,
            records: Mutex::new(records),
        })
    }

    fn path(&self, id: &Id) -> PathBuf {
        self.folder.join(hex(id))
    }

    async fn save(&self, id: &Id, record: &Record) -> Result<()> {
        self.store.set(&key(id), &serde_json::to_vec(record)?).await
    }

    pub async fn used(&self) -> u64 {
        self.records.lock().await.values().map(Record::takes).sum()
    }

    /// How much of it is there.
    async fn received(&self, id: &Id) -> Result<u64> {
        let path = self.path(id);
        blocking(move || match std::fs::metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(0),
            found => found.map(|it| it.len()),
        })
        .await
    }

    /// Makes room for a file. Returns where its upload goes on.
    async fn start(&self, user: &User, file: &pb::FileStart, space: u64) -> Result<u64, Refusal> {
        let id = parse_id(&file.id)?;
        if file.size < sealed_file_bytes(0) || file.size > sealed_file_bytes(MAX_FILE_BYTES) {
            let limit = MAX_FILE_BYTES / 1024 / 1024;
            return refuse("file_too_large", format!("files can have up to {limit} MB"));
        }
        let mut records = self.records.lock().await;
        if let Some(record) = records.get_mut(&id) {
            let is_same = record.state == State::Upload
                && (&record.user, &record.scope, record.size) == (user, &file.scope, file.size);
            if !is_same {
                return refuse("invalid_file", "there is another file with that id");
            }
            record.time_ms = now_ms();
            return or_failed(self.received(&id).await);
        }
        let unsent = |it: &&Record| it.user == *user && it.state == State::Upload;
        if records.values().filter(unsent).count() >= MAX_UNSENT {
            return refuse("too_many_files", "send or remove other files first");
        }
        let record = Record {
            scope: file.scope.clone(),
            user: *user,
            size: file.size,
            state: State::Upload,
            time_ms: now_ms(),
            is_report: false,
            is_missing: false,
        };
        let used: u64 = records.values().map(Record::takes).sum();
        if used.saturating_add(record.takes()) > space {
            return refuse("no_space", "this server has no room for more files");
        }
        or_failed(self.save(&id, &record).await)?;
        records.insert(id, record);
        Ok(0)
    }

    async fn write(&self, user: &User, piece: pb::FileData) -> Result<(), Refusal> {
        let pb::FileData { id, offset, data } = piece;
        let id = parse_id(&id)?;
        let mut records = self.records.lock().await;
        let record = records.get_mut(&id);
        let Some(record) = record.filter(|it| it.user == *user && it.state == State::Upload) else {
            return gone();
        };
        let end = offset.saturating_add(data.len() as u64);
        if data.is_empty() || data.len() > FILE_PIECE_BYTES || end > record.size {
            return refuse("invalid_file", "that piece does not fit");
        }
        record.time_ms = now_ms();
        let (path, is_last) = (self.path(&id), end == record.size);
        let written = blocking(move || {
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            if file.metadata()?.len() != offset {
                return Ok(None);
            }
            file.write_all(&data)?;
            Ok(Some(file))
        });
        let Some(file) = or_failed(written.await)? else {
            return refuse("wrong_offset", "begin again to learn where to go on");
        };
        // This can take long, and nobody else has to wait for it.
        drop(records);
        match is_last {
            true => or_failed(blocking(move || file.sync_data()).await),
            false => Ok(()),
        }
    }

    async fn read(&self, id: &Id, offset: u64) -> Result<Vec<u8>> {
        let path = self.path(id);
        blocking(move || {
            let mut file = std::fs::File::open(path)?;
            file.seek(SeekFrom::Start(offset))?;
            let mut data = Vec::with_capacity(FILE_PIECE_BYTES);
            file.take(FILE_PIECE_BYTES as u64).read_to_end(&mut data)?;
            Ok(data)
        })
        .await
    }

    async fn get(&self, id: &Id) -> Option<Record> {
        self.records.lock().await.get(id).cloned()
    }

    /// Reserves complete uploads for a message, each with its size if that is
    /// known.
    async fn claim(
        &self,
        user: &User,
        scope: &str,
        files: &[(Id, Option<u64>)],
    ) -> Result<(), Refusal> {
        let mut records = self.records.lock().await;
        let mut seen = HashSet::new();
        for (id, size) in files {
            let record = records
                .get(id)
                .filter(|it| it.user == *user && it.scope == scope && it.state == State::Upload);
            let Some(record) = record.filter(|_| seen.insert(id)) else {
                return gone();
            };
            let is_whole = or_failed(self.received(id).await)? == record.size;
            if !is_whole || size.is_some_and(|it| it != record.size) {
                return refuse("incomplete_file", "a file has not arrived completely");
            }
        }
        for (id, _) in files {
            if let Some(record) = records.get_mut(id) {
                record.state = State::Sending;
                record.time_ms = now_ms();
                or_failed(self.save(id, record).await)?;
            }
        }
        Ok(())
    }

    /// Remembers what became of the message with these.
    async fn settle(&self, files: &[(Id, Option<u64>)], state: State) {
        let mut records = self.records.lock().await;
        for (id, _) in files {
            if let Some(record) = records.get_mut(id) {
                record.state = state;
                record.time_ms = now_ms();
                // The sweep finds out by itself if this fails.
                if let Err(err) = self.save(id, record).await {
                    eprintln!("cannot remember what a file belongs to: {err:#}");
                }
            }
        }
    }

    /// Deletes a file, if it is still as `expected`.
    async fn remove(&self, id: &Id, expected: impl Fn(&Record) -> bool) -> Result<bool> {
        let mut records = self.records.lock().await;
        if !records.get(id).is_some_and(expected) {
            return Ok(false);
        }
        let path = self.path(id);
        blocking(move || delete(&path)).await?;
        if let Some(entry) = self.store.get(&key(id)).await? {
            self.store.delete(&key(id), entry.revision).await?;
        }
        records.remove(id);
        Ok(true)
    }

    /// Has the same file again, as an upload for another scope. `None` if it is
    /// gone, or if there are too many of them.
    async fn copy(
        &self,
        id: &Id,
        from: &str,
        user: &User,
        to: &str,
        space: u64,
    ) -> Result<Option<Id>> {
        let mut records = self.records.lock().await;
        let is_reported = |it: &&Record| it.is_report && it.user == *user;
        if records.values().filter(is_reported).count() >= MAX_REPORTED {
            return Ok(None);
        }
        let Some(record) = records.get(id).filter(|it| it.scope == from) else {
            return Ok(None);
        };
        // These outlive the message that they are from, so they have a limit too.
        let copies = records.values().filter(|it| it.is_report);
        if copies.map(|it| it.size).sum::<u64>() + record.size > space {
            return Ok(None);
        }
        if self.received(id).await? != record.size {
            return Ok(None);
        }
        let mut new = Id::default();
        getrandom::fill(&mut new).map_err(|err| anyhow::anyhow!("no randomness: {err}"))?;
        let record = Record {
            scope: to.into(),
            user: *user,
            size: record.size,
            state: State::Upload,
            time_ms: now_ms(),
            is_report: true,
            is_missing: false,
        };
        self.save(&new, &record).await?;
        let (old, path) = (self.path(id), self.path(&new));
        // Files never change once they are complete.
        blocking(move || {
            std::fs::hard_link(&old, &path).or_else(|_| std::fs::copy(&old, &path).map(drop))
        })
        .await?;
        records.insert(new, record);
        Ok(Some(new))
    }
}

/// The files of a message, with their encrypted size if the server can know it.
pub fn of(event: &pb::TextEvent) -> Vec<(Id, Option<u64>)> {
    if let Some(sealed) = &event.sealed {
        let ids = sealed.files.iter().filter_map(|it| parse_id(it).ok());
        return ids.map(|it| (it, None)).collect();
    }
    let files = event.files.iter().flat_map(|it| [&it.content, &it.preview]);
    let id = |it: &pb::File| Some((parse_id(&it.id).ok()?, Some(sealed_file_bytes(it.size))));
    files.flatten().filter_map(id).collect()
}

fn has(event: &pb::TextEvent, id: &Id) -> bool {
    of(event).iter().any(|(it, _)| it == id)
}

/// What agents learn of a file.
pub fn describe(file: &pb::Attachment) -> Value {
    json!({
        "name": file.name,
        "type": file.media_type,
        "size": file.content.as_ref().map_or(0, |it| it.size),
    })
}

pub fn check(files: &[pb::Attachment], config: &Config) -> Result<(), Refusal> {
    let is_valid = |it: &pb::File| {
        it.id.len() == size_of::<Id>() && it.key.len() == 32 && it.size <= MAX_FILE_BYTES
    };
    for file in files {
        let valid = file.content.as_ref().is_some_and(is_valid)
            && file.preview.as_ref().is_none_or(is_valid)
            && (1..=MAX_NAME).contains(&file.name.len())
            && !file.name.contains(char::is_control)
            && file.media_type.len() <= MAX_MEDIA_TYPE
            && file.media_type.bytes().all(|it| it.is_ascii_graphic());
        if !valid {
            return refuse("invalid_file", "a file has an invalid description");
        }
        config.check_words(&file.name)?;
    }
    if files.len() > MAX_FILES {
        let message = format!("a message can have {MAX_FILES} files");
        return refuse("too_many_files", message);
    }
    Ok(())
}

/// Checks the files that someone shows of a message that they report.
pub fn check_report(said: &pb::TextEvent, shown: &[pb::Attachment]) -> Result<(), Refusal> {
    check(shown, &Config::default())?;
    let mut files = shown.iter().flat_map(|it| [&it.content, &it.preview]);
    let is_part = |it: &pb::File| parse_id(&it.id).is_ok_and(|id| has(said, &id));
    match files.all(|it| it.as_ref().is_none_or(is_part)) {
        true => Ok(()),
        false => refuse("invalid_file", "that file is not part of the message"),
    }
}

impl Talker {
    fn files(&self) -> Result<&Files, Refusal> {
        match &self.shared.files {
            Some(files) => Ok(files),
            None => refuse("no_files", "this server does not keep files"),
        }
    }

    pub fn check_may_send(&self) -> Result<(), Refusal> {
        match self.shared.allowances(&self.member.user).send_files {
            true => Ok(()),
            false => refuse("not_allowed", "you cannot send files on this server"),
        }
    }

    pub async fn start_file(&self, file: pb::FileStart) -> Result<(), Refusal> {
        let files = self.files()?;
        self.check_may_send()?;
        self.check_entry(&file.scope).await?;
        if is_inbox(&file.scope) {
            return refuse("not_allowed", "nobody can write there");
        }
        let space = self.shared.rules().file_space;
        let received = files.start(&self.member.user, &file, space).await?;
        let state = Body::FileState(pb::FileState {
            id: file.id,
            received,
        });
        self.member.outbox.send(0, state);
        Ok(())
    }

    pub async fn take_piece(&self, piece: pb::FileData) -> Result<(), Refusal> {
        self.check_may_send()?;
        self.files()?.write(&self.member.user, piece).await
    }

    pub async fn drop_file(&self, id: &[u8]) -> Result<(), Refusal> {
        let is_own = |it: &Record| it.user == self.member.user && it.state == State::Upload;
        or_failed(self.files()?.remove(&parse_id(id)?, is_own).await).map(drop)
    }

    /// Sends one piece of a file whose message they may read.
    pub async fn send_piece(&self, request: pb::FileRequest) -> Result<(), Refusal> {
        let pb::FileRequest { scope, id, offset } = request;
        let files = self.files()?;
        let since = self.entry(&scope).await?;
        let file = parse_id(&id)?;
        let Some(record) = files.get(&file).await.filter(|it| it.scope == scope) else {
            return gone();
        };
        let may_read = match record.state {
            State::Upload | State::Sending => false,
            State::Brief => true,
            State::Sent(number) => {
                number >= since && self.shared.has_file(&file, &scope, number).await?
            }
        };
        if !may_read || offset >= record.size {
            return gone();
        }
        let Ok(data) = files.read(&file, offset).await else {
            // Backups leave files out.
            return gone();
        };
        let data = data.into();
        let piece = Body::FileData(pb::FileData { id, offset, data });
        self.member.outbox.send_patiently(piece).await;
        Ok(())
    }

    /// Reserves the files of a message that is about to be saved.
    pub async fn claim_files(&self, event: &pb::TextEvent) -> Result<Claim, Refusal> {
        let files = of(event);
        if !files.is_empty() {
            let kept = self.files()?;
            kept.claim(&self.member.user, &event.scope, &files).await?;
        }
        Ok(Claim(files))
    }

    pub async fn settle_files(&self, claim: Claim, state: State) {
        if let Some(files) = self.shared.files.as_ref().filter(|_| !claim.0.is_empty()) {
            files.settle(&claim.0, state).await;
        }
    }

    /// Copies files from a reported message for those who get the report.
    /// `shown` has their keys, and passed [`check_report`].
    pub async fn copy_files(
        &self,
        said: &pb::TextEvent,
        shown: Vec<pb::Attachment>,
        to: &str,
    ) -> Result<Vec<pb::Attachment>, Refusal> {
        let Some(files) = &self.shared.files else {
            return Ok(Vec::new());
        };
        let from = match said.origin.is_empty() {
            true => &said.scope,
            false => &said.origin,
        };
        let space = self.shared.rules().file_space;
        let copy = async |file: Option<pb::File>| {
            let Some(file) = file else {
                return Ok(None);
            };
            let id = parse_id(&file.id)?;
            let id = or_failed(files.copy(&id, from, &self.member.user, to, space).await)?;
            let id = id.map(|it| it.to_vec().into());
            Ok(id.map(|id| pb::File { id, ..file }))
        };
        let mut copies = Vec::new();
        for file in shown {
            let content = copy(file.content.clone()).await?;
            if content.is_some() {
                let preview = copy(file.preview.clone()).await?;
                copies.push(pb::Attachment {
                    content,
                    preview,
                    ..file
                });
            }
        }
        Ok(copies)
    }
}

/// Files that nobody else can send or remove until they are settled.
pub struct Claim(Vec<(Id, Option<u64>)>);

impl Shared {
    async fn has_file(&self, id: &Id, scope: &str, number: u64) -> Result<bool, Refusal> {
        let Some(histories) = &self.histories else {
            return Ok(false);
        };
        let mut history = or_unsaved(histories.open(scope, now_ms()).await)?;
        let event = or_unsaved(history.get(number, now_ms()).await)?;
        Ok(event.is_some_and(|it| has(&it, id)))
    }

    /// Deletes the files of a message that was erased.
    pub async fn erase_files(&self, event: &pb::TextEvent) {
        let Some(files) = &self.files else {
            return;
        };
        for (id, _) in of(event) {
            let belongs = |it: &Record| it.state == State::Sent(event.number);
            if let Err(err) = files.remove(&id, belongs).await {
                eprintln!("cannot delete a file, trying again later: {err:#}");
            }
        }
    }

    /// Finds the message of a file whose sending was interrupted.
    async fn find_message(&self, id: &Id, scope: &str) -> Result<Option<u64>> {
        let Some(histories) = &self.histories else {
            return Ok(None);
        };
        let mut before = 0;
        loop {
            let mut history = histories.open(scope, now_ms()).await?;
            let (messages, more) = history.page(0, 0, before, now_ms()).await?;
            if let Some(event) = messages.iter().find(|it| has(it, id)) {
                return Ok(Some(event.number));
            }
            match messages.first().filter(|_| more) {
                Some(first) => before = first.number,
                None => return Ok(None),
            }
        }
    }

    /// Deletes every file that no message needs any more.
    pub async fn sweep_files(&self) -> Result<()> {
        let Some(files) = &self.files else {
            return Ok(());
        };
        let records = files.records.lock().await.clone();
        for (id, record) in records {
            let patience = match record.state {
                State::Sending => SENDING_MS,
                _ => UNSENT_MS,
            };
            let is_new = record.time_ms + patience > now_ms();
            let is_needed = match record.state {
                State::Sent(number) => match self.has_file(&id, &record.scope, number).await {
                    Ok(has) => has,
                    // Better too late than by mistake.
                    Err(_) => continue,
                },
                _ if is_new => true,
                State::Sending => match self.find_message(&id, &record.scope).await? {
                    Some(number) => {
                        files.settle(&[(id, None)], State::Sent(number)).await;
                        true
                    }
                    None => false,
                },
                State::Upload | State::Brief => false,
            };
            if !is_needed {
                files.remove(&id, |it| *it == record).await?;
            }
        }
        Ok(())
    }
}

/// Does that for ever.
pub async fn run(shared: Arc<Shared>) {
    if shared.files.is_none() {
        return;
    }
    let mut interval = interval(SWEEP);
    loop {
        interval.tick().await;
        if let Err(err) = shared.sweep_files().await {
            eprintln!("cannot delete old files, trying again later: {err:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: User = [1; 32];
    /// For one file and a bit.
    const ROOM: u64 = LEAST_BYTES + 100;

    fn start(id: u8, size: u64) -> pb::FileStart {
        pb::FileStart {
            scope: "lobby".into(),
            id: vec![id; 16].into(),
            size,
        }
    }

    fn piece(id: u8, offset: u64, data: &[u8]) -> pb::FileData {
        pb::FileData {
            id: vec![id; 16].into(),
            offset,
            data: data.to_vec().into(),
        }
    }

    #[tokio::test]
    async fn uploads_go_on_after_a_restart_and_need_room() {
        let folder = std::env::temp_dir().join(format!("beamspeak-{}", uuid::Uuid::new_v4()));
        let store = Store::memory().unwrap();
        let files = Files::open(folder.clone(), store.clone()).await.unwrap();
        assert_eq!(files.start(&ANN, &start(1, 40), ROOM).await.unwrap(), 0);
        files.write(&ANN, piece(1, 0, &[7; 30])).await.unwrap();
        let again = files.write(&ANN, piece(1, 0, &[7; 30])).await;
        assert_eq!(again.unwrap_err().code, "wrong_offset");
        let beyond = files.write(&ANN, piece(1, 30, &[7; 11])).await;
        assert_eq!(beyond.unwrap_err().code, "invalid_file");
        let foreign = files.write(&[2; 32], piece(1, 30, &[7; 10])).await;
        assert_eq!(foreign.unwrap_err().code, "unknown_file");
        let full = files.start(&ANN, &start(2, 40), ROOM).await;
        assert_eq!(full.unwrap_err().code, "no_space", "tiny ones count too");
        let early = files.claim(&ANN, "lobby", &[([1; 16], None)]).await;
        assert_eq!(early.unwrap_err().code, "incomplete_file");
        std::fs::write(folder.join(hex(&[9; 16])), b"left over").unwrap();
        drop(files);

        let files = Files::open(folder.clone(), store).await.unwrap();
        assert!(!folder.join(hex(&[9; 16])).exists());
        assert_eq!(files.start(&ANN, &start(1, 40), ROOM).await.unwrap(), 30);
        files.write(&ANN, piece(1, 30, &[7; 10])).await.unwrap();
        let wrong = files.claim(&ANN, "lobby", &[([1; 16], Some(41))]).await;
        assert_eq!(wrong.unwrap_err().code, "incomplete_file");
        files
            .claim(&ANN, "lobby", &[([1; 16], Some(40))])
            .await
            .unwrap();
        assert_eq!(files.read(&[1; 16], 35).await.unwrap(), [7; 5]);
        assert_eq!(files.used().await, LEAST_BYTES);
        for _ in 0..MAX_REPORTED {
            let copy = files.copy(&[1; 16], "lobby", &ANN, "owners", ROOM).await;
            assert!(copy.unwrap().is_some());
        }
        let copy = files.copy(&[1; 16], "lobby", &ANN, "owners", ROOM).await;
        assert!(
            copy.unwrap().is_none(),
            "nobody can fill the disk with reports"
        );
        assert_eq!(
            files.used().await,
            LEAST_BYTES,
            "nor keep others from sending"
        );
        let copies: Vec<Id> = files.records.lock().await.keys().copied().collect();
        for id in copies.into_iter().filter(|it| *it != [1; 16]) {
            assert!(files.remove(&id, |_| true).await.unwrap());
        }
        std::fs::rename(folder.join(hex(&[1; 16])), folder.join("elsewhere")).unwrap();
        let restored = Files::open(folder.clone(), files.store.clone())
            .await
            .unwrap();
        assert_eq!(restored.used().await, 0, "backups have no files");
        std::fs::rename(folder.join("elsewhere"), folder.join(hex(&[1; 16]))).unwrap();
        assert!(files.remove(&[1; 16], |_| true).await.unwrap());
        assert_eq!(files.used().await, 0);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        std::fs::remove_dir(folder).unwrap();
    }
}
