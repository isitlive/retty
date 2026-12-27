//! Keep unsent edits in memory. A push from a worker must never replace the
//! editor under the cursor, even when all the document slots are occupied.

use super::{ArtifactViewMode, CanvasArtifact, MAX_ARTIFACTS, Scratchpad, SessionCanvas};

#[derive(Clone, Copy)]
pub(super) struct CloseDocument {
    pub session: usize,
    document: u64,
    revision: u64,
}

impl SessionCanvas {
    fn drafting(&self) -> bool {
        !self.composer.is_empty() || self.composer.edit.preedit().is_some()
    }

    pub fn has_unsent_edits(&self) -> bool {
        self.drafting()
            || self
                .artifacts
                .iter()
                .any(|item| item.is_modified() || item.source.preedit().is_some())
    }

    pub fn waiting_count(&self) -> usize {
        self.waiting.len()
    }

    /// Local opens are explicit. Background deliveries leave an active source
    /// editor (including its selection and undo stack) in place.
    pub(super) fn insert_document(&mut self, artifact: CanvasArtifact, incoming: bool) -> bool {
        let editing = self.view_mode == ArtifactViewMode::Source;
        let keep_selection = incoming
            && (editing
                || self.drafting()
                || self.document_menu
                || self.active().is_some_and(CanvasArtifact::is_modified));
        if self.artifacts.len() >= MAX_ARTIFACTS {
            let candidate = self.artifacts.iter().position(|item| {
                !(item.is_modified()
                    || item.source.preedit().is_some()
                    || ((keep_selection || editing) && Some(item.id) == self.active_artifact))
            });
            let Some(index) = candidate else {
                if incoming {
                    // The daemon retains originals. Bound the in-memory waiting
                    // list separately from open documents with local edits.
                    if self.waiting.len() == MAX_ARTIFACTS {
                        self.waiting.pop_front();
                    }
                    self.waiting.push_back(artifact);
                }
                return false;
            };
            self.artifacts.remove(index);
        }
        let id = artifact.id;
        self.artifacts.push(artifact);
        self.reveal_active = true;
        if keep_selection {
            return false;
        }
        self.active_artifact = Some(id);
        self.view_mode = ArtifactViewMode::Read;
        true
    }
}

impl Scratchpad {
    pub fn close_artifact(&mut self, session: usize, document: u64) {
        let Some(item) = self
            .canvas(session)
            .artifacts
            .iter()
            .find(|a| a.id == document)
        else {
            return;
        };
        if item.is_modified() || item.source.preedit().is_some() {
            self.pending_close = Some(CloseDocument {
                session,
                document,
                revision: item.source.content_revision(),
            });
        } else {
            self.remove_document(session, document);
        }
    }

    pub fn closing_document(&self) -> Option<&CanvasArtifact> {
        let target = self.pending_close?;
        self.canvas(target.session)
            .artifacts
            .iter()
            .find(|a| a.id == target.document)
    }

    pub fn finish_document_close(&mut self, discard: bool) -> bool {
        let Some(target) = self.pending_close.take() else {
            return false;
        };
        let canvas = self.canvas(target.session);
        if discard
            && canvas.active().is_some_and(|a| {
                a.id == target.document && a.source.content_revision() == target.revision
            })
        {
            self.remove_document(target.session, target.document);
        }
        true
    }

    fn remove_document(&mut self, session: usize, document: u64) {
        let canvas = self.canvas_mut(session);
        let Some(pos) = canvas.artifacts.iter().position(|a| a.id == document) else {
            return;
        };
        canvas.artifacts.remove(pos);
        let queued = canvas.waiting.pop_front();
        let opened = queued.as_ref().map(|a| a.id);
        canvas.artifacts.extend(queued);
        if canvas.active_artifact == Some(document) {
            canvas.active_artifact = opened.or_else(|| {
                canvas
                    .artifacts
                    .get(pos)
                    .or_else(|| canvas.artifacts.last())
                    .map(|a| a.id)
            });
            canvas.view_mode = ArtifactViewMode::Read;
            canvas.reveal_active = true;
        }
        self.zoom_target = None;
        if let Some(id) = opened {
            self.prefetch_artifact_images(session, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(id: u64) -> CanvasArtifact {
        CanvasArtifact {
            id,
            title: format!("doc-{id}"),
            original: "original".into(),
            source: rune::TextEdit::new("original"),
            host: None,
            base_dir: None,
            #[cfg(unix)]
            daemon_note_id: None,
            #[cfg(unix)]
            images: Vec::new(),
        }
    }

    #[test]
    fn a_burst_of_reports_preserves_the_editor_and_the_oldest_changed_document() {
        let mut c = SessionCanvas::default();
        c.insert_document(artifact(1), false);
        c.active_mut()
            .unwrap()
            .source
            .replace_text_recorded("keep me");
        c.insert_document(artifact(2), false);
        c.view_mode = ArtifactViewMode::Source;
        for id in 3..=32 {
            c.reveal_active = false;
            assert!(!c.insert_document(artifact(id), true));
            assert!(c.reveal_active);
            assert_eq!(c.active_artifact, Some(2));
            assert_eq!(c.view_mode, ArtifactViewMode::Source);
        }
        assert_eq!(c.artifacts.len(), MAX_ARTIFACTS);
        assert_eq!(c.artifacts[0].source.text, "keep me");
        assert_eq!(c.artifacts[1].id, 2);
        assert_eq!(c.artifacts.last().unwrap().id, 32);
        assert_eq!(c.waiting_count(), 0);
    }

    #[test]
    fn an_incoming_report_keeps_the_document_being_quoted_in_a_draft() {
        let mut c = SessionCanvas::default();
        for id in 1..=MAX_ARTIFACTS as u64 {
            assert!(c.insert_document(artifact(id), false));
        }
        c.active_artifact = Some(1);
        c.composer
            .edit
            .replace_text_recorded("About the first report");
        assert!(!c.insert_document(artifact(50), true));
        assert_eq!(c.active().unwrap().id, 1);
        assert_eq!(c.artifacts.len(), MAX_ARTIFACTS);
        assert_eq!(c.artifacts.last().unwrap().id, 50);
        assert_eq!(c.composer.edit.text, "About the first report");
        assert!(c.has_unsent_edits());
    }

    #[test]
    fn all_modified_documents_have_priority_over_pending_or_local_opens() {
        let mut sp = Scratchpad::new(Default::default());
        let c = sp.canvas_mut(1);
        for id in 1..=MAX_ARTIFACTS as u64 {
            assert!(c.insert_document(artifact(id), false));
            c.active_mut()
                .unwrap()
                .source
                .replace_text_recorded("draft");
        }
        assert!(!c.insert_document(artifact(90), false));
        assert_eq!(c.waiting_count(), 0);
        for id in [91, 92] {
            assert!(!c.insert_document(artifact(id), true));
        }
        assert!(c.artifacts.iter().all(CanvasArtifact::is_modified));
        assert_eq!(c.waiting_count(), 2);
        let active = c.active_artifact.unwrap();
        sp.close_artifact(1, active);
        sp.active_source_mut(1)
            .unwrap()
            .replace_text_recorded("newer");
        assert!(sp.finish_document_close(true));
        assert_eq!(sp.canvas(1).active().unwrap().source.text, "newer");
        sp.close_artifact(1, active);
        assert!(sp.finish_document_close(false));
        assert_eq!(sp.canvas(1).waiting_count(), 2);
        sp.close_artifact(1, active);
        assert!(sp.finish_document_close(true));
        assert_eq!(sp.canvas(1).active_artifact, Some(91));
        assert_eq!(sp.canvas(1).waiting_count(), 1);
        assert_eq!(sp.canvas(1).artifacts.len(), MAX_ARTIFACTS);
        assert_eq!(sp.canvas(2).waiting_count(), 0);
        sp.close_artifact(1, 91);
        assert_eq!(sp.canvas(1).active_artifact, Some(92));
    }
}
