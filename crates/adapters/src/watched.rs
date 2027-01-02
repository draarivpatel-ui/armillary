//! Only independent, accepted JSONL files can sit out a watcher pass. Discovery,
//! shadowing and validation still run over the entire approved manifest.
use super::*;

struct Reading {
    stamp: FileStamp,
    source: SourceProvenance,
    session: String,
    accepted: bool,
}

#[derive(Default)]
pub struct WatchedFiles {
    settings: Option<(AdapterDef, Vec<PathBuf>)>,
    files: HashMap<String, Reading>,
    skipped: Vec<(String, String)>,
}

pub(super) struct Pass<'a> {
    watch: &'a mut WatchedFiles,
    known: &'a dyn Fn(&str) -> Option<SourceProvenance>,
    codex: bool,
}

impl WatchedFiles {
    pub fn batches(
        &mut self,
        adapter: &AdapterDef,
        source: &HistorySourceDef,
        context: &SourceContext,
        env: &dyn crate::env::Environment,
        known: &dyn Fn(&str) -> Option<SourceProvenance>,
    ) -> Result<Vec<ImportBatch>, Box<dyn std::error::Error>> {
        self.skipped.clear();
        if !matches!(adapter.id.as_str(), "claude-code" | "codex-cli")
            || source.format != "jsonl" || source.module.is_some()
            || adapter.history_sources.as_slice() != std::slice::from_ref(source)
        {
            self.files.clear();
            return AdapterEngine::source_batches(adapter, source, context, env);
        }
        adapter.validate()?;
        let settings = (adapter.clone(), context.approved_roots.clone());
        if self.settings.as_ref() != Some(&settings) {
            self.files.clear();
            self.settings = Some(settings);
        }
        let files = AdapterEngine::source_files(source, context, env)?;
        let pass = Pass { watch: self, known, codex: adapter.id == "codex-cli" };
        AdapterEngine::manifest(adapter, source, context, env, &files, Some(pass), None, None, false)
    }

    /// No empty stand-in batches: a concurrent request for a reread must never
    /// turn an omitted file into an empty snapshot in the archive.
    pub fn skipped(&self) -> &[(String, String)] { &self.skipped }

    pub fn accept(&mut self, source: &SourceProvenance, stored: &[String]) {
        if let Some(entry) = self.files.get_mut(&source.source_path) {
            if stored.len() == 1 && stored[0] == entry.session {
                entry.source = source.clone();
                entry.accepted = true;
            }
        }
    }
}

impl Pass<'_> {
    pub(super) fn read(
        self,
        boundary: &ReadBoundary,
        files: &[PathBuf],
        manifest: Vec<(&PathBuf, String)>,
        read: impl Fn(&Path, &str, &mut Option<FileStamp>) -> ImportBatch,
    ) -> Vec<ImportBatch> {
        let mut old = std::mem::take(&mut self.watch.files);
        let mut threads = HashSet::new();
        let mut linked = HashSet::new();
        for (thread, id) in files.iter().filter_map(|p| codex::rollout(p)) {
            if thread != id || !threads.insert(thread) {
                linked.insert(thread);
            }
        }
        let mut sessions = HashSet::new();
        let mut shared = HashSet::new();
        let mut note = |id: &str| {
            if !sessions.insert(id.to_owned()) {
                shared.insert(id.to_owned());
            }
        };
        let mut slots = Vec::new();
        for (file, relative) in manifest {
            let rollout = codex::rollout(file);
            let independent = (file.extension().is_some_and(|ext| ext == "jsonl")
                || (self.codex && rollout.is_some()))
                && !rollout.is_some_and(|(thread, _)| linked.contains(thread));
            if let Some(entry) = old.remove(&relative).filter(|e| {
                independent && e.accepted && boundary.unchanged(file, &e.stamp)
                    && (self.known)(&e.source.key()).as_ref() == Some(&e.source)
            }) {
                note(&entry.session);
                self.watch.files.insert(relative.clone(), entry);
                slots.push((file, relative, None));
                continue;
            }
            let mut stamp = None;
            let batch = read(file, &relative, &mut stamp);
            for session in &batch.sessions {
                note(&session.session.id);
            }
            if let (Some(stamp), [one]) = (stamp, batch.sessions.as_slice()) {
                if independent && batch.read_status == ReadStatus::Complete && batch.diagnostics.is_empty()
                    && one.session.native_parent_id.is_none()
                {
                    self.watch.files.insert(relative.clone(), Reading {
                        stamp, source: batch.source.clone(), session: one.session.id.clone(), accepted: false,
                    });
                }
            }
            slots.push((file, relative, Some(batch)));
        }
        // A new file can name an old chat. Reopen its other copy in manifest order
        // before the archive compares either of them, regardless of filename order.
        self.watch.files.retain(|_, e| !shared.contains(&e.session));
        slots.into_iter().filter_map(|(file, relative, batch)| {
            if batch.is_some() { return batch; }
            if let Some(entry) = self.watch.files.get(&relative) {
                self.watch.skipped.push((entry.source.key(), entry.session.clone()));
                None
            } else {
                Some(read(file, &relative, &mut None))
            }
        }).collect()
    }
}
