set -e
cp app/src-tauri/Cargo.lock proof/lane/; mkdir -p proof/lane/tests
{ sed '/^mod tests {/,$d' app/src-tauri/src/importer.rs; echo 'mod cut {}'; } > proof/lane/src/importer.rs
sed -e '/^#\[path = "..\/src\/archive_api.rs"\]/d; /^mod archive_api;/d' app/src-tauri/tests/shrunk_database.rs > proof/lane/tests/shrunk_database.rs
cp -R app/src-tauri/tests/shrunk_database proof/lane/tests/
