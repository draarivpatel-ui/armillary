# ChatGPT and Claude export file imports

## Decision

Armillary should not take the full export-file importer in one 0.2.0 step without a larger budget or more reuse in the importer pipeline. The design needs no archive-format change, but a careful implementation is larger than the about 900 product-line gate in the task. This document is the design and the small first step.

## What the person sees

1. The Field Guide gets one button named **Import an export file** near the source setup controls.
2. The button opens the system file window. Armillary accepts one `.zip` file or one `conversations.json` file. It reads nothing before the person chooses the file.
3. Armillary scans the chosen file in place and shows a preview before anything is imported: service, file name, conversation count, date range, how many conversations are new, how many are damaged, and how many branch messages will be kept separately.
4. The person can cancel before import. During import the window stays responsive, progress is visible, and Cancel stops between streaming units or archive transactions.
5. The result says how many conversations were new, how many were already in the archive, how many damaged conversations were skipped, and what changed if the file changed after the preview.

The file is never changed, copied elsewhere, or sent over the network. The same first-run consent rule used for history reads applies before the picker or any file read.

## Public format evidence

Neither service publishes a versioned schema for these privacy exports, so the design accepts the overlapping shapes used by public converters and their fixtures.

ChatGPT sources:

- [chatgpt-migration](https://github.com/alexfedoseev/chatgpt-migration) documents the `mapping` tree, `current_node`, parent links, `author.role`, `content.parts`, and Unix times in seconds.
- [chatgpt-export-parser](https://github.com/davidfant/chatgpt-export-parser) walks from `current_node` through parents and reverses the result, which is the active branch.
- [goblin.ly](https://github.com/aryasaatvik/goblin.ly) handles skipped system or hidden entries and multimodal parts.
- Public export packaging notes in those projects show one `conversations.json`, numbered files such as `conversations-000.json`, and privacy packages that can nest the export zip.

Claude sources:

- [claude-export-to-markdown](https://github.com/baryon/claude-export-to-markdown) reads a top-level list of conversations with `uuid`, `name`, timestamps, and `chat_messages`.
- [claude-export-viewer](https://github.com/jkjohnson/claude-export-viewer) handles `sender`, typed `content` blocks, attachments, and branch lineage.
- The public [Claude export conversion notes](https://gist.github.com/hugodias/35127252f9045f95a996a93f1c0302b7) show `current_leaf_message_uuid` as the active leaf and parent message ids as the branch chain.

Where public consumers differ, the importer should accept both rather than pick one exact snapshot: `chat_messages` or `messages`, `sender` or `role`, `conversation_id` or `id`, and either one JSON file or numbered conversation files.

## Normalization rules

- The active ChatGPT branch is the path from the root to `current_node`. Other message-bearing children are not current and must not be mixed into the active transcript.
- The active Claude branch is the parent chain ending at `current_leaf_message_uuid`. If the leaf is absent or damaged, the conversation is damaged rather than guessed.
- Hidden system messages, memory or instruction blocks, reasoning blocks, and error scaffolding are not shown as user or assistant text.
- Visible text is kept byte for byte. Markdown, whitespace, code and ordering are not rewritten.
- Claude typed content keeps text, tool use, and tool result blocks in their source order. Thinking and redacted thinking are omitted. A top-level `text` field is used only when the typed content has no text block.
- Attachments and files become the archive's existing attachment block. The importer keeps the file name, mime type when present, and a source reference. It does not embed or copy file bytes.
- ChatGPT regenerated or edited-away branch messages can use the archive's existing taken-back session mechanism, with the active conversation as parent. Claude branch messages use the same mechanism. Nothing needs a new archive field.
- Existing secret masking stays in the shared archive ingestion path. Export import must not add a second unmasked path.

## Identity and reimport rules

- Store namespaces are separate for ChatGPT export and Claude export. Stable session ids come from the existing normalized id algorithm and the service conversation id.
- Message ids use the existing normalized message id algorithm and native message ids where present.
- Reimporting the same export is an idempotent archive replay.
- A newer export with the same conversation id is a new generation or revision under the existing provenance rules. The fullest stored version wins by the archive's ordinary rules; new messages can join a conversation that grew.
- A conversation removed by the person stays removed because removal is already honored inside archive snapshot import.
- The importer must not identify conversations by title, text hash, or date. Those are editable and can collide.
- Preview state is only a local consistency check. Import compares the later scan with the preview and reports changed counts. It does not trust a stale preview as permission to write.

## Streaming and damage rules

- The JSON reader yields one top-level conversation object at a time. It accepts either a top-level array or an object with a `conversations` array. It never loads the whole export.
- A single conversation object has a hard cap. Oversized or malformed objects are counted as damaged and skipped while scanning continues.
- A zip reader uses the central directory, recognizes `conversations.json` and numbered `conversations-*.json` shards, reads them in numeric order, and supports one nested export zip in the privacy package layout.
- Total uncompressed conversation JSON is capped. Entries, nesting depth, compressed nested zip size, and total archive entries are capped. Too much data gets one plain sentence.
- Unsupported compression, a wrong zip, CRC damage, truncation, and unreadable files produce plain typed errors. No partial transaction is committed for a failed archive batch.
- A damaged conversation is skipped and counted. Sound conversations in the same file still import.
- Import uses bounded chunks of conversations per archive transaction. Cancellation is checked between objects and between chunks.

## Interface and archive integration

- Registry ids should be `chatgpt-export` and `claude-export`, distinct from detection-only desktop entries. Their display names are ChatGPT export and Claude export.
- The existing agents list, filters, search grouping, statistics labels, family glyphs, and archive export then need no contract change. Archive export continues to carry the stable agent id.
- Commands must be declared in the Tauri command manifest and capability list. Import can run only after a successful picker preview for the same canonical path, which prevents the webview from naming an arbitrary file directly.
- The presentation bridge needs typed answers for the new commands so browser presentation mode never reports an unknown command.

## Test plan

All fixtures must be invented. No real export or real chat may be opened.

1. ChatGPT active branch: a mapping tree with a current answer, an edited-away answer, a hidden system message, a multimodal attachment, exact punctuation, and a damaged sibling object.
2. ChatGPT variants: `conversation_id` and `id`, tree and flat `messages`, one JSON file, numbered shards, object envelope, and nested zip.
3. Claude active branch: `chat_messages` and `messages`, `sender` and `role`, text and typed content, thinking omitted, tool use and result order, attachments without copied bytes, and edited-away leaf lineage.
4. Reimport: same bytes twice, grown export a month later, removed archive conversation, duplicate native ids, and a file changed after preview.
5. Damage: truncated object, oversized object, invalid JSON, wrong zip, unsupported compression, CRC damage, nested zip, and uncompressed-size cap.
6. Scale: generated 20,000 small conversations and a 200 MB file, with cancellation and memory measurement.
7. UI: preview does not import, confirm imports once, cancel stays responsive, typed failure text is plain, no access state disables the button, and screen reader names are correct.
8. Security: direct command invocation without a picker choice is refused, the command manifest exactly matches capabilities, and presentation mode has typed answers.

## Suggested implementation order

1. Add the streaming scanner and invented format fixtures as one reviewed library step.
2. Add archive normalization and idempotent chunk import, still without UI.
3. Add the picker preview, guarded import command, cancellation, progress, and Field Guide panel.
4. Add presentation answers, documentation, privacy notes, release notes, screenshots, and scale measurements.

Even a compact version of these steps is expected to exceed the task's about 900 product-line budget unless more of the existing importer runner is reused. That is the reason this branch stops at the proposal instead of shipping a large patch.
