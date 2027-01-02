mod json_stream;
mod normalize;
mod scan;

pub use normalize::{
    export_store, normalized_sessions, sha256_hex, stable_session_id_for, ExportMessage, ParsedConversation,
};
pub use scan::{scan_export, ExportError, ExportService, ScanSummary, ScannedConversation, EXPORT_ADAPTER_VERSION};

/// Conversations imported in one archive transaction. Small enough for bounded memory,
/// large enough that a 20,000 conversation export is not 20,000 transactions.
pub const IMPORT_CHUNK: usize = 50;
