//! End-to-end integration tests for Pakpak's pure-Rust engines (zero external tools invoked).

use pakpak_lib::engine::{
    compress_files, extract_archive_session, open_archive_session, test_archive_session,
    SessionStore,
};
use pakpak_lib::types::{AppSettings, CompressRequest, ExtractRequest};
use pakpak_lib::util::ProgressReporter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn fixture(rel: &str) -> String {
    format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), rel)
}

fn test_reporter(id: &str, phase: &str) -> Arc<ProgressReporter> {
    Arc::new(ProgressReporter::for_test(
        id,
        phase,
        0,
        Arc::new(AtomicBool::new(false)),
    ))
}

fn default_settings() -> AppSettings {
    AppSettings {
        folder_mode: "direct".into(),
        overwrite_mode: "overwrite".into(),
        ..AppSettings::default()
    }
}

fn make_compress_req(sources: Vec<String>, dest: &Path, format: &str) -> CompressRequest {
    CompressRequest {
        confirmed_outputs: Vec::new(),
        sources,
        dest_path: dest.to_string_lossy().to_string(),
        format: format.to_string(),
        password: String::new(),
        level: 5,
        encrypt_headers: false,
        solid: true,
        volume_size_mb: 0,
        task_id: format!("cmp-{}", format.replace('.', "_")),
    }
}

fn make_extract_req(session_id: &str, dest: &Path) -> ExtractRequest {
    ExtractRequest {
        session_id: session_id.to_string(),
        dest_dir: dest.to_string_lossy().to_string(),
        selected_paths: Vec::new(),
        inner_prefix: String::new(),
        folder_mode: Some("direct".into()),
        overwrite_mode: Some("overwrite".into()),
        password: None,
        task_id: format!("extract-{}", session_id),
        open_after: false,
    }
}

fn write_sample_tree(dir: &Path) -> (Vec<u8>, Vec<u8>) {
    fs::create_dir_all(dir.join("docs/sub")).unwrap();
    let text1 = ("Pakpak 中文测试文件 alpha beta gamma\n".repeat(500)).into_bytes();
    let text2: Vec<u8> = (0..120_000u32).map(|i| ((i * 13 + (i >> 3)) % 251) as u8).collect();
    fs::write(dir.join("docs/hello.txt"), &text1).unwrap();
    fs::write(dir.join("docs/sub/data.bin"), &text2).unwrap();
    fs::write(dir.join("readme.md"), b"# Pakpak Test\nHello world!\n").unwrap();
    (text1, text2)
}

fn compress_ok(req: &CompressRequest) {
    let res = compress_files(req, test_reporter(&req.task_id, "compress")).unwrap();
    assert!(!res.output_files.is_empty());
}

#[test]
fn short_or_growing_sources_cannot_be_silently_padded_or_cut() {
    use pakpak_lib::formats::{cpio::CpioWriter, tar::TarWriter};
    for size in [2, 6] {
        let mut tar = TarWriter::new(Vec::new());
        let mut cpio = CpioWriter::new(Vec::new());
        assert!(tar.add_file("a", size, 0, &mut &b"abc"[..]).is_err());
        assert!(cpio.add_file("a", size, 0, &mut &b"abc"[..]).is_err());
    }
    let mut cpio = CpioWriter::new(Vec::new());
    assert!(cpio.add_file("a", u32::MAX as u64 + 1, 0, &mut &b""[..]).is_err());
}

#[test]
fn broken_tar_headers_and_truncated_payloads_are_rejected_by_both_readers() {
    use pakpak_lib::formats::tar::{scan_tar_stream, TarWriter};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("broken.tar");
    let mut writer = TarWriter::new(Vec::new());
    writer.add_file("file.txt", 7, 0, &mut &b"example"[..]).unwrap();
    let archive = writer.finish().unwrap();
    let mut bad_header = archive.clone();
    bad_header[1] ^= 1;
    for bad in [&archive[..515], &archive[..1050], &bad_header[..]] {
        fs::write(&path, bad).unwrap();
        assert!(open_archive_session(&SessionStore::new(), &path.to_string_lossy(), None, "auto").is_err());
        assert!(scan_tar_stream(bad, "auto", |_, _| Ok(())).is_err());
    }
}

#[test]
fn corrupt_zip_fails_integrity_check_extraction_and_drag_without_replacing_data() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("data.txt");
    let dest = tmp.path().join("test.zip");
    let payload = b"stored member with checksum";
    fs::write(&src, payload).unwrap();
    let mut req = make_compress_req(vec![src.to_string_lossy().into_owned()], &dest, "zip");
    req.level = 0;
    compress_ok(&req);
    let mut damaged = fs::read(&dest).unwrap();
    let offset = damaged.windows(payload.len()).position(|w| w == payload).unwrap();
    damaged[offset] ^= 1;
    fs::write(&dest, damaged).unwrap();
    let store = SessionStore::new();
    let view = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
    let id = &view.session_id;
    let settings = default_settings();
    assert!(test_archive_session(&store, id, None, &settings, test_reporter("crc", "test")).is_err());
    let err = extract_archive_session(&store, &make_extract_req(id, tmp.path()), &settings,
        test_reporter("crc", "extract")).unwrap_err();
    assert_eq!(err.code, "CHECKSUM_MISMATCH");
    assert_eq!(fs::read(&src).unwrap(), payload);
    let stage = tmp.path().join("drag");
    assert!(pakpak_lib::engine::extract_for_drag_with_reporter(&store, id, &["data.txt".into()],
        None, &stage, test_reporter("crc", "extract")).is_err());
    assert_eq!(fs::read_dir(stage).unwrap().count(), 0);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 3);
}

#[test]
fn skip_and_rename_keep_a_file_created_during_extraction() {
    use pakpak_lib::util::{create_staging_file, finalize_staging};
    use std::io::Write;
    for mode in ["skip", "rename"] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("data");
        let (mut file, stage) = create_staging_file(&path).unwrap();
        file.write_all(b"staged").unwrap();
        drop(file);
        fs::write(&path, b"concurrent").unwrap();
        let output = finalize_staging(&stage, &path, mode).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"concurrent");
        assert!(!stage.exists());
        if mode == "skip" {
            assert!(output.is_none());
        } else {
            assert_eq!(fs::read(output.unwrap()).unwrap(), b"staged");
        }
    }
}

#[test]
fn failed_or_cancelled_stream_preserves_existing_file() {
    use pakpak_lib::formats::write_stream_entry;
    struct CancelAtEof(Arc<ProgressReporter>);
    impl std::io::Read for CancelAtEof {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            self.0.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(0)
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("data.bin");
    for size in [1, 9, 0] {
        fs::write(&path, b"existing").unwrap();
        let rep = test_reporter("short-read", "extract");
        let mut input: Box<dyn std::io::Read> = if size == 0 {
            Box::new(CancelAtEof(rep.clone()))
        } else {
            Box::new(&b"abc"[..])
        };
        let err = write_stream_entry(&mut input, "data.bin", false, Some(size), 0,
            tmp.path(), "overwrite", &rep).unwrap_err();
        assert_eq!(err.code, if size == 0 { "CANCELLED" } else { "SIZE_MISMATCH" });
        assert_eq!(fs::read(&path).unwrap(), b"existing");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
}

#[test]
fn extracting_never_replaces_the_open_archive_or_uses_an_outdated_index() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src/data.zip");
    fs::create_dir(src.parent().unwrap()).unwrap();
    fs::write(&src, b"member").unwrap();
    let archive = tmp.path().join("data.zip");
    compress_ok(&make_compress_req(vec![src.to_string_lossy().into_owned()], &archive, "zip"));
    let original = fs::read(&archive).unwrap();
    let store = SessionStore::new();
    let view = open_archive_session(&store, &archive.to_string_lossy(), None, "auto").unwrap();
    let run = |req: &ExtractRequest| extract_archive_session(&store, req, &default_settings(), test_reporter("extract", "extract"));
    let mut req = make_extract_req(&view.session_id, tmp.path());
    assert_eq!(run(&req).unwrap_err().code, "OUTPUT_IS_SOURCE");
    assert_eq!(fs::read(&archive).unwrap(), original);
    req.overwrite_mode = Some("skip".into());
    let res = run(&req).unwrap();
    assert_eq!((res.written_files, res.written_bytes, res.skipped_files), (0, 0, 1));
    req.overwrite_mode = Some("rename".into());
    assert_eq!(run(&req).unwrap().written_bytes, 6);
    assert_eq!(fs::read(tmp.path().join("data (1).zip")).unwrap(), b"member");
    req.selected_paths = vec!["data.zip".into(), "missing".into()];
    assert_eq!(run(&req).unwrap_err().code, "ENTRY_NOT_FOUND");
    req.selected_paths.clear();
    fs::write(&archive, b"replacement").unwrap();
    assert_eq!(run(&req).unwrap_err().code, "ARCHIVE_CHANGED");
}

#[cfg(windows)]
#[test]
fn locked_extraction_target_keeps_the_old_file_and_releases_the_temp_file() {
    use pakpak_lib::formats::write_stream_entry;
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("data.txt");
    fs::write(&path, b"existing").unwrap();
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    let write = || write_stream_entry(&mut &b"new"[..], "data.txt", false, Some(3),
        0, tmp.path(), "overwrite", &test_reporter("locked", "extract"));
    assert!(write().is_err());
    drop(lock);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    write().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
}

#[cfg(windows)]
#[test]
fn locked_second_volume_keeps_the_whole_old_set() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("data.bin");
    let mut seed = 0x12345678u32;
    let payload: Vec<u8> = (0..1_500_000).map(|_| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u8
    }).collect();
    fs::write(&src, payload).unwrap();
    let first = tmp.path().join("test.7z.001");
    let second = tmp.path().join("test.7z.002");
    fs::write(&first, b"old 1").unwrap();
    fs::write(&second, b"old 2").unwrap();
    let mut req = make_compress_req(vec![src.to_string_lossy().into_owned()], &tmp.path().join("test.7z"), "7z");
    req.volume_size_mb = 1;
    req.level = 0;
    req.confirmed_outputs = pakpak_lib::engine::compression_conflicts(&req).unwrap();
    assert_eq!(req.confirmed_outputs.len(), 2);
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&second).unwrap();
    assert!(compress_files(&req, test_reporter("split", "compress")).is_err());
    drop(lock);
    assert!(fs::read(&first).unwrap() == b"old 1");
    assert_eq!(fs::read(&second).unwrap(), b"old 2");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 3);
    assert_eq!(compress_files(&req, test_reporter("retry", "compress")).unwrap().output_files.len(), 2);
    fs::write(&src, b"small").unwrap();
    req.confirmed_outputs = pakpak_lib::engine::compression_conflicts(&req).unwrap();
    let err = compress_files(&req, test_reporter("shorter", "compress")).unwrap_err();
    assert_eq!(err.code, "STALE_VOLUMES");
    assert_eq!(pakpak_lib::engine::compression_conflicts(&req).unwrap(), req.confirmed_outputs);
}

#[test]
fn compression_requires_confirmation_of_the_current_file_and_valid_options() {
    use pakpak_lib::engine::compression_conflicts;
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("data.txt");
    let dest = tmp.path().join("out.zip");
    fs::write(&src, b"source").unwrap();
    fs::write(&dest, b"existing").unwrap();
    let mut req = make_compress_req(vec![src.to_string_lossy().into_owned()], &dest, "zip");
    let run = |r: &CompressRequest| compress_files(r, test_reporter("existing", "compress"));
    assert_eq!(run(&req).unwrap_err().code, "OUTPUT_CHANGED");
    req.confirmed_outputs = compression_conflicts(&req).unwrap();
    fs::write(&dest, b"changed after confirmation").unwrap();
    assert_eq!(run(&req).unwrap_err().code, "OUTPUT_CHANGED");
    assert_eq!(fs::read(&dest).unwrap(), b"changed after confirmation");
    req.confirmed_outputs = compression_conflicts(&req).unwrap();
    assert_eq!(run(&req).unwrap().written_files, 1);
    req.format = "tar".into();
    req.password = "must never be ignored".into();
    assert_eq!(run(&req).unwrap_err().code, "INVALID_REQUEST");
    req.password.clear();
    req.format = "gz".into();
    req.sources = vec![tmp.path().to_string_lossy().into_owned()];
    assert_eq!(compression_conflicts(&req).unwrap_err().code, "INVALID_REQUEST");
}

#[test]
fn compression_never_overwrites_an_input_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("existing.zip");
    fs::write(&src, b"original bytes").unwrap();
    for input in [src.as_path(), tmp.path()] {
        let req = make_compress_req(vec![input.to_string_lossy().into_owned()], &src, "zip");
        let err = compress_files(&req, test_reporter("same", "compress")).unwrap_err();
        assert_eq!(err.code, "OUTPUT_IS_SOURCE");
        assert_eq!(fs::read(&src).unwrap(), b"original bytes");
    }
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn cancelled_compression_keeps_previous_archive_and_cleans_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("data.txt");
    let dest = tmp.path().join("out.zip");
    fs::write(&src, b"source").unwrap();
    fs::write(&dest, b"previous archive").unwrap();
    let req = make_compress_req(vec![src.to_string_lossy().into_owned()], &dest, "zip");
    let rep = test_reporter("cancel", "compress");
    rep.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(compress_files(&req, rep).unwrap_err().code, "CANCELLED");
    assert_eq!(fs::read(&dest).unwrap(), b"previous archive");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}

#[test]
fn zip_update_preserves_unrelated_backup_and_contents() {
    use pakpak_lib::formats::zip_engine::update_zip_atomic;
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("数据.txt");
    let dest = tmp.path().join("out.zip");
    let backup = dest.with_extension("pakpak.bak");
    fs::write(&src, b"original").unwrap();
    fs::write(&backup, b"unrelated").unwrap();
    compress_ok(&make_compress_req(vec![src.to_string_lossy().into_owned()], &dest, "zip"));
    let rep = test_reporter("update", "compress");
    let new_files = [(src.clone(), "second.txt".into(), 8, 0)];
    update_zip_atomic(&dest, &new_files, &[], &[], 0, "", &rep).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), b"unrelated");
    let rep = test_reporter("delete", "compress");
    update_zip_atomic(&dest, &[], &[], &["数据.txt".into()], 5, "", &rep).unwrap();
    let store = SessionStore::new();
    let view = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].path, "second.txt");
    assert_eq!(view.entries[0].method, "Store");
    assert_eq!(fs::read(&backup).unwrap(), b"unrelated");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 3);
}

#[test]
fn zip_deletion_uses_the_display_encoding_and_preserves_case_distinct_siblings() {
    use pakpak_lib::formats::zip_engine::update_zip_with_encoding;
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("case.zip");
    let mut writer = zip::ZipWriter::new(fs::File::create(&dest).unwrap());
    writer.set_comment("archive comment").unwrap();
    for name in ["Dir/Case.txt", "Dir/case.txt", "中文.txt"] {
        writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(name.as_bytes()).unwrap();
    }
    drop(writer.finish().unwrap());
    let store = SessionStore::new();
    let view = open_archive_session(&store, &dest.to_string_lossy(), None, "cp437").unwrap();
    let encoded = view.entries.iter().find(|e| !e.is_dir && !e.path.contains('/')).unwrap();
    assert_ne!(encoded.path, "中文.txt");
    let rep = test_reporter("delete", "compress");
    update_zip_with_encoding(&dest, &[], &[], &[encoded.path.clone(), "Dir/Case.txt".into()],
        5, "", "cp437", &rep).unwrap();
    let view = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
    assert_eq!(view.info.comment, "archive comment");
    let names: Vec<_> = view.entries.iter().filter(|e| !e.is_dir).map(|e| e.path.as_str()).collect();
    assert_eq!(names, ["Dir/case.txt"]);
}

#[test]
fn mixed_zip_password_prompt_precedes_writes_and_does_not_block_plain_selection() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("mixed.zip");
    let mut writer = zip::ZipWriter::new(fs::File::create(&dest).unwrap());
    writer.start_file("plain.txt", SimpleFileOptions::default()).unwrap();
    writer.write_all(b"plain").unwrap();
    let options = SimpleFileOptions::default().with_aes_encryption_bytes(zip::AesMode::Aes256, b"test");
    writer.start_file("protected.txt", options).unwrap();
    writer.write_all(b"private").unwrap();
    drop(writer.finish().unwrap());
    let store = SessionStore::new();
    let view = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
    let out = tmp.path().join("extracted");
    let mut req = make_extract_req(&view.session_id, &out);
    req.overwrite_mode = Some("rename".into());
    let extract = |req: &ExtractRequest| {
        extract_archive_session(&store, req, &default_settings(), test_reporter("zip", "extract"))
    };
    assert_eq!(extract(&req).unwrap_err().code, "PASSWORD_REQUIRED");
    assert!(!out.join("plain.txt").exists());
    req.selected_paths = vec!["plain.txt".into()];
    assert_eq!(extract(&req).unwrap().written_files, 1);
    req.selected_paths = vec!["protected.txt".into()];
    req.password = Some("test".into());
    assert_eq!(extract(&req).unwrap().written_files, 1);
    assert_eq!(fs::read(out.join("protected.txt")).unwrap(), b"private");
    assert_eq!(fs::read_dir(out).unwrap().count(), 2);
}

#[test]
fn uncompressed_tar_preserves_selected_empty_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("tree");
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("other.txt"), b"unselected").unwrap();
    let dest = tmp.path().join("tree.tar");
    compress_ok(&make_compress_req(vec![src.to_string_lossy().into_owned()], &dest, "tar"));
    let store = SessionStore::new();
    let view = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
    let out = tmp.path().join("out");
    let mut req = make_extract_req(&view.session_id, &out);
    req.selected_paths = vec!["tree/empty".into()];
    extract_archive_session(&store, &req, &default_settings(), test_reporter("tar", "extract")).unwrap();
    assert!(out.join("tree/empty").is_dir());
    assert!(!out.join("tree/other.txt").exists());
}

#[test]
fn cancelled_reader_is_not_retryable_and_keeps_error_code() {
    use pakpak_lib::util::ProgressReader;
    use std::io::Read;
    let rep = test_reporter("cancel", "compress");
    rep.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut reader = ProgressReader { inner: &b"data"[..], reporter: &rep };
    let err = reader.read(&mut [0; 4]).unwrap_err();
    assert_ne!(err.kind(), std::io::ErrorKind::Interrupted);
    assert_eq!(pakpak_lib::errors::ApiError::from(err).code, "CANCELLED");
}

#[test]
fn zip_aes_roundtrip_and_password_flow() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let (t1, t2) = write_sample_tree(&src);
    let zip_path = tmp.path().join("secure.zip");

    let mut req = make_compress_req(vec![src.to_string_lossy().to_string()], &zip_path, "zip");
    req.password = "Pakpak密码123".into();
    compress_ok(&req);

    let settings = default_settings();
    let store = SessionStore::new();
    let view = open_archive_session(&store, &zip_path.to_string_lossy(), None, "auto").unwrap();
    assert!(view.info.encrypted);
    assert!(view.entries.iter().any(|e| e.path.ends_with("hello.txt")));

    let out_no_pwd = tmp.path().join("out_no_pwd");
    let r_no = extract_archive_session(
        &store,
        &make_extract_req(&view.session_id, &out_no_pwd),
        &settings,
        test_reporter("e0", "extract"),
    );
    assert!(r_no.is_err());

    assert!(open_archive_session(&store, &zip_path.to_string_lossy(), Some("wrong"), "auto").is_err());

    let view2 = open_archive_session(&store, &zip_path.to_string_lossy(), Some("Pakpak密码123"), "auto").unwrap();
    let tested = test_archive_session(&store, &view2.session_id, None, &settings, test_reporter("zt", "test")).unwrap();
    assert!(tested >= 3);

    let out_ok = tmp.path().join("out_ok");
    extract_archive_session(&store, &make_extract_req(&view2.session_id, &out_ok), &settings, test_reporter("e1", "extract")).unwrap();
    assert_eq!(fs::read(find_file_named(&out_ok, "hello.txt").unwrap()).unwrap(), t1);
    assert_eq!(fs::read(find_file_named(&out_ok, "data.bin").unwrap()).unwrap(), t2);
}

#[test]
fn sevenz_roundtrip_and_official_fixture_and_multivolume() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src7");
    let (t1, t2) = write_sample_tree(&src);
    let s7 = tmp.path().join("own.7z");

    let mut req = make_compress_req(vec![src.to_string_lossy().to_string()], &s7, "7z");
    req.password = "7zpass".into();
    req.encrypt_headers = true;
    compress_ok(&req);

    let settings = default_settings();
    let store = SessionStore::new();
    let missing = open_archive_session(&store, &s7.to_string_lossy(), None, "auto").unwrap_err();
    assert_eq!(missing.code, "PASSWORD_REQUIRED", "{missing:?}");
    let wrong = open_archive_session(&store, &s7.to_string_lossy(), Some("wrong"), "auto").unwrap_err();
    assert!(matches!(wrong.code.as_str(), "BAD_PASSWORD" | "BAD_PASSWORD_OR_CORRUPT" | "CHECKSUM_MISMATCH"), "{wrong:?}");
    let view = open_archive_session(&store, &s7.to_string_lossy(), Some("7zpass"), "auto").unwrap();
    let out7 = tmp.path().join("out7");
    extract_archive_session(&store, &make_extract_req(&view.session_id, &out7), &settings, test_reporter("e7", "extract")).unwrap();
    assert_eq!(fs::read(find_file_named(&out7, "hello.txt").unwrap()).unwrap(), t1);
    assert_eq!(fs::read(find_file_named(&out7, "data.bin").unwrap()).unwrap(), t2);

    // Official 7-Zip 26 fixture (LZMA2 + Chinese name)
    let off7z = fixture("7z/sample-lzma2.7z");
    let v_off = open_archive_session(&store, &off7z, None, "auto").unwrap();
    let out_off = tmp.path().join("out_off");
    extract_archive_session(&store, &make_extract_req(&v_off.session_id, &out_off), &settings, test_reporter("eo", "extract")).unwrap();
    let hello_found = find_file_named(&out_off, "hello.txt").expect("hello.txt from official 7z");
    assert!(fs::read_to_string(hello_found).unwrap().contains("Pakpak 7z fixture"));
    let cn_found = find_file_named(&out_off, "中文文件.txt").expect("中文文件.txt from official 7z");
    assert!(fs::read_to_string(cn_found).unwrap().contains("中文测试 ABC 123"));

    // Official 7-Zip encrypted fixture with header encryption
    let enc7z = fixture("7z/encrypted.7z");
    assert!(open_archive_session(&store, &enc7z, None, "auto").is_err());
    let v_enc = open_archive_session(&store, &enc7z, Some("pakpak-test"), "auto").unwrap();
    let out_enc = tmp.path().join("out_enc");
    extract_archive_session(&store, &make_extract_req(&v_enc.session_id, &out_enc), &settings, test_reporter("ee", "extract")).unwrap();
    assert!(find_file_named(&out_enc, "hello.txt").is_some());

    // Multi-volume 7z split into 1MB parts -> ConcatReader reopen & extract
    let big_dir = tmp.path().join("big_src");
    fs::create_dir_all(&big_dir).unwrap();
    let big_data: Vec<u8> = {
        let mut s: u32 = 0x12345678;
        let mut v = Vec::with_capacity(2_600_000);
        while v.len() < 2_600_000 {
            s ^= s << 13; s ^= s >> 17; s ^= s << 5;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v.truncate(2_600_000);
        v
    };
    fs::write(big_dir.join("blob.bin"), &big_data).unwrap();
    let mv7z = tmp.path().join("split.7z");
    let mut mv_req = make_compress_req(vec![big_dir.to_string_lossy().to_string()], &mv7z, "7z");
    mv_req.volume_size_mb = 1;
    let mv_res = compress_files(&mv_req, test_reporter("7v", "compress")).unwrap();
    assert!(mv_res.output_files.len() >= 2, "expected >=2 7z volumes, got {:?}", mv_res.output_files);
    let first_part = PathBuf::from(format!("{}.001", mv7z.to_string_lossy()));
    assert!(first_part.exists(), "expected {}.001 split part", mv7z.display());

    let v_mv = open_archive_session(&store, &first_part.to_string_lossy(), None, "auto").unwrap();
    assert!(v_mv.info.multi_volume, "should recognize multi-volume 7z");
    let out_mv = tmp.path().join("out_mv");
    extract_archive_session(&store, &make_extract_req(&v_mv.session_id, &out_mv), &settings, test_reporter("em", "extract")).unwrap();
    let extracted_blob = find_file_named(&out_mv, "blob.bin").unwrap();
    assert_eq!(fs::read(extracted_blob).unwrap(), big_data);
}

#[test]
fn rar_roundtrip_real_winrar_fixtures_and_multivolume() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = default_settings();
    let store = SessionStore::new();

    // Real WinRAR-produced RAR archives from rars test corpus
    for name in ["rar5_winrar.rar", "rar3_text.rar", "rar2_normal.rar", "rar13_repeat.rar", "rar5_comment.rar"] {
        let p = fixture(&format!("rar/{}", name));
        let v = open_archive_session(&store, &p, None, "auto").unwrap();
        assert!(!v.entries.is_empty(), "{} should list entries", name);
        let out = tmp.path().join(format!("out_{}", name));
        extract_archive_session(&store, &make_extract_req(&v.session_id, &out), &settings, test_reporter("er", "extract")).unwrap();
    }

    // Encrypted WinRAR fixtures (password = "password" from rars README)
    for name in ["rar4_encrypted.rar", "rar5_password_aes.rar"] {
        let p = fixture(&format!("rar/{}", name));
        let v = open_archive_session(&store, &p, Some("password"), "auto").unwrap();
        let out = tmp.path().join(format!("out_pw_{}", name));
        let mut req = make_extract_req(&v.session_id, &out);
        req.password = Some("password".into());
        extract_archive_session(&store, &req, &settings, test_reporter("erp", "extract")).unwrap();
        // Verify extracted non-empty
        assert!(dir_has_files(&out));
    }

    // Self-written RAR5 compressed + encrypted via Builder, then reopen/extract
    let src = tmp.path().join("rsrc");
    let (t1, t2) = write_sample_tree(&src);
    let rar_out = tmp.path().join("own.rar");
    let mut req = make_compress_req(vec![src.to_string_lossy().to_string()], &rar_out, "rar");
    req.password = "rarpw".into();
    req.encrypt_headers = true;
    compress_ok(&req);

    let v_r = open_archive_session(&store, &rar_out.to_string_lossy(), Some("rarpw"), "auto").unwrap();
    let count = test_archive_session(&store, &v_r.session_id, None, &settings, test_reporter("rt", "test")).unwrap();
    assert_eq!(count, v_r.entries.iter().filter(|e| !e.is_dir).count());
    let out_own = tmp.path().join("out_own_rar");
    let mut ex_req = make_extract_req(&v_r.session_id, &out_own);
    ex_req.password = Some("rarpw".into());
    let full = extract_archive_session(&store, &ex_req, &settings, test_reporter("exr", "extract")).unwrap();
    assert_eq!(full.written_files, count);
    ex_req.overwrite_mode = Some("skip".into());
    let skip = extract_archive_session(&store, &ex_req, &settings, test_reporter("exr-skip", "extract")).unwrap();
    assert_eq!((skip.written_files, skip.written_bytes, skip.skipped_files), (0, 0, count));
    let f1 = find_file_named(&out_own, "hello.txt").unwrap();
    assert_eq!(fs::read(f1).unwrap(), t1);
    let f2 = find_file_named(&out_own, "data.bin").unwrap();
    assert_eq!(fs::read(f2).unwrap(), t2);

    // Multi-volume RAR via Builder volume_size (2.5MB random-ish data, 1MB volumes)
    let big_dir = tmp.path().join("rbig");
    fs::create_dir_all(&big_dir).unwrap();
    let big_data: Vec<u8> = {
        let mut s: u32 = 0x87654321;
        let mut v = Vec::with_capacity(2_500_000);
        while v.len() < 2_500_000 {
            s ^= s << 13; s ^= s >> 17; s ^= s << 5;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v.truncate(2_500_000);
        v
    };
    fs::write(big_dir.join("payload.dat"), &big_data).unwrap();
    let mv_rar_base = tmp.path().join("mvr.rar");
    let mut mreq = make_compress_req(vec![big_dir.to_string_lossy().to_string()], &mv_rar_base, "rar");
    mreq.volume_size_mb = 1;
    mreq.password = String::new();
    mreq.encrypt_headers = false;
    let mres = compress_files(&mreq, test_reporter("rmv", "compress")).unwrap();
    let first_rar = mres.output_files.iter().find(|p| p.ends_with(".part1.rar") || p.ends_with(".rar")).cloned();
    let first_rar = PathBuf::from(first_rar.expect("first RAR volume output"));
    assert!(mres.output_files.len() >= 2, "expected >=2 RAR volumes, got {:?}", mres.output_files);
    println!("RAR volume outputs (count={}): {:?}", mres.output_files.len(), mres.output_files);
    mreq.confirmed_outputs = pakpak_lib::engine::compression_conflicts(&mreq).unwrap();
    assert_eq!(mreq.confirmed_outputs.len(), mres.output_files.len());
    let retry = compress_files(&mreq, test_reporter("rmv-retry", "compress")).unwrap();
    assert_eq!(retry.output_files, mres.output_files);

    let v_m = open_archive_session(&store, &first_rar.to_string_lossy(), None, "auto").unwrap();
    assert!(v_m.info.multi_volume, "RAR multi-volume flag should be true");
    let out_mr = tmp.path().join("out_mr");
    extract_archive_session(&store, &make_extract_req(&v_m.session_id, &out_mr), &settings, test_reporter("emr", "extract")).unwrap();
    let got = find_file_named(&out_mr, "payload.dat").expect("payload.dat from multivol RAR");
    assert_eq!(fs::read(got).unwrap(), big_data);
}

#[test]
fn tar_gz_zst_xz_bz2_and_single_streams_and_cpio_cab() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("tsrc");
    let (t1, t2) = write_sample_tree(&src);
    let settings = default_settings();
    let store = SessionStore::new();

    for fmt in ["tar", "tar.gz", "tar.bz2", "tar.xz", "tar.zst", "tar.lzma", "tar.lz", "tar.z", "tar.lz4", "tar.br"] {
        let ext = fmt.trim_start_matches("tar");
        let _ = ext;
        let dest = tmp.path().join(format!("arch.{}", fmt));
        let req = make_compress_req(vec![src.to_string_lossy().to_string()], &dest, fmt);
        compress_files(&req, test_reporter("tc", "compress")).unwrap();

        let v = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
        assert!(v.entries.iter().any(|e| e.name == "hello.txt"), "{} must list hello.txt, got {:?}", fmt, v.entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>());
        let out = tmp.path().join(format!("out_{}", fmt.replace('.', "_")));
        extract_archive_session(&store, &make_extract_req(&v.session_id, &out), &settings, test_reporter("te", "extract")).unwrap();
        let f1 = find_file_named(&out, "hello.txt").expect("hello.txt extracted");
        assert_eq!(fs::read(f1).unwrap(), t1, "tar format {} text mismatch", fmt);
        let f2 = find_file_named(&out, "data.bin").unwrap();
        assert_eq!(fs::read(f2).unwrap(), t2, "tar format {} bin mismatch", fmt);
    }

    // Single file compression formats
    let single_src = tmp.path().join("single.txt");
    let single_data = b"single stream payload - Pakpak pure Rust!".repeat(2000);
    fs::write(&single_src, &single_data).unwrap();
    for fmt in ["gz", "bz2", "xz", "zst", "lzma", "lz", "lz4", "br", "z"] {
        let dest = tmp.path().join(format!("single.txt.{}", fmt));
        let req = make_compress_req(vec![single_src.to_string_lossy().to_string()], &dest, fmt);
        compress_files(&req, test_reporter("sc", "compress")).unwrap();
        let v = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
        let out = tmp.path().join(format!("sout_{}", fmt));
        extract_archive_session(&store, &make_extract_req(&v.session_id, &out), &settings, test_reporter("se", "extract")).unwrap();
        assert_eq!(fs::read(out.join("single.txt")).unwrap(), single_data, "single {} mismatch", fmt);
    }

    // CPIO + CAB via engine
    for fmt in ["cpio", "cpio.gz", "cpio.xz", "cab"] {
        let dest = tmp.path().join(format!("c_{}", fmt.replace('.', "_")));
        let req = make_compress_req(vec![src.to_string_lossy().to_string()], &dest, fmt);
        compress_files(&req, test_reporter("cc", "compress")).unwrap();
        let v = open_archive_session(&store, &dest.to_string_lossy(), None, "auto").unwrap();
        let out = tmp.path().join(format!("cout_{}", fmt.replace('.', "_")));
        extract_archive_session(&store, &make_extract_req(&v.session_id, &out), &settings, test_reporter("ce", "extract")).unwrap();
        let f1 = find_file_named(&out, "hello.txt").unwrap();
        assert_eq!(fs::read(f1).unwrap(), t1, "container {} mismatch", fmt);
    }
}

fn find_file_named(dir: &Path, name: &str) -> Option<PathBuf> {
    fn walk(d: &Path, name: &str) -> Option<PathBuf> {
        for e in fs::read_dir(d).ok()?.filter_map(|x| x.ok()) {
            let p = e.path();
            if p.is_dir() {
                if let Some(f) = walk(&p, name) {
                    return Some(f);
                }
            } else if e.file_name().to_string_lossy() == name {
                return Some(p);
            }
        }
        None
    }
    walk(dir, name)
}

fn dir_has_files(dir: &Path) -> bool {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.filter_map(|x| x.ok()) {
            if e.path().is_file() || dir_has_files(&e.path()) {
                return true;
            }
        }
    }
    false
}

// Serialize tests that mutate shared HKCU file-association / context-menu keys so they never
// race each other (deleting a parent key while another test writes under it causes ERROR_KEY_DELETED).
#[cfg(windows)]
fn read_zip_registry_default() -> String {
    use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(uc) = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.zip\UserChoice",
        KEY_READ,
    ) {
        let p: String = uc.get_value("ProgId").unwrap_or_default();
        if !p.trim().is_empty() {
            return p.trim().to_string();
        }
    }
    if let Ok(k) = hkcu.open_subkey_with_flags(r"Software\Classes\.zip", KEY_READ) {
        let v: String = k.get_value("").unwrap_or_default();
        if !v.trim().is_empty() {
            return v;
        }
    }
    RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey_with_flags(".zip", KEY_READ)
        .ok()
        .and_then(|k| k.get_value::<String, _>("").ok())
        .unwrap_or_default()
}

#[cfg(windows)]
static HKCU_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(windows)]
fn hkcu_test_guard() -> std::sync::MutexGuard<'static, ()> {
    HKCU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(windows)]
#[test]
fn windows_file_association_lifecycle_non_destructive() {
    let _guard = hkcu_test_guard();
    use pakpak_lib::win32;
    use pakpak_lib::win_assoc;
    use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    // Ensure test doesn't clobber the user's .zip default association
    let zip_default_before = read_zip_registry_default();

    // Snapshot any pre-existing HKCU .cpio override to restore afterwards
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let cpio_key_path = r"Software\Classes\.cpio";
    let orig_default_val: Option<String> = hkcu
        .open_subkey_with_flags(cpio_key_path, KEY_READ)
        .ok()
        .and_then(|k| k.get_value::<String, _>("").ok());
    let orig_hkcr_default: String = RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey_with_flags(".cpio", KEY_READ)
        .ok()
        .and_then(|k| k.get_value::<String, _>("").ok())
        .unwrap_or_default();
    let orig_user_choice: String = hkcu
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.cpio\UserChoice",
            KEY_READ,
        )
        .ok()
        .and_then(|k| k.get_value::<String, _>("ProgId").ok())
        .unwrap_or_default();
    let orig_explicit_prog = if !orig_user_choice.trim().is_empty() {
        orig_user_choice.trim().to_string()
    } else if let Some(v) = &orig_default_val {
        if !v.trim().is_empty() {
            v.trim().to_string()
        } else {
            orig_hkcr_default.trim().to_string()
        }
    } else {
        orig_hkcr_default.trim().to_string()
    };

    let result: pakpak_lib::errors::AppResult<()> = (|| {
        // 1. Register ProgIDs, Capabilities, OpenWithProgids silently (non-destructive)
        win_assoc::ensure_registered()?;
        let classes = hkcu.open_subkey_with_flags(r"Software\Classes", KEY_READ)?;
        let (cmd_k, _) = classes.create_subkey(r"Pakpak.cpio\shell\open\command")?;
        let cmd: String = cmd_k.get_value("")?;
        assert!(cmd.contains("Pakpak") && cmd.contains("%1"), "command value: {}", cmd);

        // Check Capabilities & RegisteredApplications entries exist
        let cap_k = hkcu.open_subkey(r"Software\Pakpak\Capabilities\FileAssociations")?;
        let fa: String = cap_k.get_value(".cpio")?;
        assert_eq!(fa, "Pakpak.cpio");
        let regapps = hkcu.open_subkey(r"Software\RegisteredApplications")?;
        let ra: String = regapps.get_value("Pakpak")?;
        assert!(ra.contains("Pakpak"));

        // 2. "关联后缀名" (Open With only, must NOT change default or report is_default=true)
        let st = win_assoc::set_open_with_association(&[".cpio".to_string()], true)?;
        let row = st.iter().find(|r| r.ext == ".cpio").expect("cpio status row");
        assert!(row.associated, "OpenWithProgids association should be present");
        let expected_default = orig_explicit_prog.eq_ignore_ascii_case("Pakpak.cpio");
        assert_eq!(
            row.is_default, expected_default,
            "OpenWithProgids candidate must not be reported as default (handler={})",
            row.current_handler
        );
        if !expected_default {
            // AssocQueryStringW falls back to OpenWithProgids -> Pakpak.cpio, but statuses() must not.
            assert_eq!(win32::effective_prog_id(".cpio"), "Pakpak.cpio");
            assert_ne!(row.current_handler, "Pakpak.cpio");
            if orig_explicit_prog.is_empty() {
                assert!(
                    row.current_handler.is_empty(),
                    "candidate-only row with no real default should have empty current_handler, got {}",
                    row.current_handler
                );
            }
        }
        // Unrelated extensions' real defaults must stay non-Pakpak
        if !zip_default_before.eq_ignore_ascii_case("Pakpak.zip") {
            let zip_row = st.iter().find(|r| r.ext == ".zip").unwrap();
            assert!(!zip_row.is_default, ".zip (handler={}) must not be reported as Pakpak default", zip_row.current_handler);
        }

        // 3. Set default for this single test extension
        let st_def = win_assoc::set_associations(&[".cpio".to_string()], true)?;
        let row_def = st_def.iter().find(|r| r.ext == ".cpio").unwrap();
        assert!(row_def.is_default, ".cpio should now be default to Pakpak (handler={})", row_def.current_handler);
        assert_eq!(win32::effective_prog_id(".cpio"), "Pakpak.cpio", "effective_prog_id via shlwapi must return Pakpak.cpio when set");

        // 4. Remove default & remove OpenWith association
        let _ = win_assoc::set_associations(&[".cpio".to_string()], false)?;
        let st_off = win_assoc::set_open_with_association(&[".cpio".to_string()], false)?;
        let row_off = st_off.iter().find(|r| r.ext == ".cpio").unwrap();
        assert!(!row_off.is_default, ".cpio default to Pakpak should be removed");
        assert!(!row_off.associated, ".cpio OpenWith association should be removed");
        assert_ne!(win32::effective_prog_id(".cpio"), "Pakpak.cpio", "after removal effective_prog_id must not be Pakpak.cpio");
        Ok(())
    })();

    // Always restore original .cpio HKCU default value precisely (None means delete default value, NOT write "")
    if let Ok((k, _)) = hkcu.create_subkey(cpio_key_path) {
        let _ = k.delete_value("");
        if let Some(v) = &orig_default_val {
            let _ = k.set_value("", v);
        }
    }
    // Remove test OpenWithProgids marker we may have created during setup
    let _ = win_assoc::set_open_with_association(&[".cpio".to_string()], false);

    result.unwrap();
    let zip_default_after = read_zip_registry_default();
    assert_eq!(zip_default_before, zip_default_after, ".zip default must NOT be altered by tests");
    println!("association lifecycle test passed; .zip default untouched = {}", zip_default_after);
}

#[cfg(windows)]
#[test]
fn context_menu_lifecycle_non_destructive() {
    let _guard = hkcu_test_guard();
    use pakpak_lib::types::ContextMenuOptions;
    use pakpak_lib::shell_menu;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let zip_before = read_zip_registry_default();

    let result: pakpak_lib::errors::AppResult<()> = (|| {
        let opts = ContextMenuOptions {
            enabled: true,
            archive_menu: true,
            open_item: true,
            extract_here: true,
            extract_to: true,
            compress_item: true,
            background_item: true,
        };
        let st = shell_menu::apply(&opts)?;
        assert!(st.is_windows);
        assert!(st.enabled);
        assert!(st.open_item && st.extract_here && st.extract_to);
        assert!(st.compress_item && st.background_item);
        assert_eq!(st.archive_ext_registered, st.archive_ext_total);
        assert!(st.archive_ext_total > 20, "expected rich archive extension coverage");

        let pakpak_key = hkcu.open_subkey_with_flags(
            r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak",
            KEY_READ,
        )?;
        let sub_cmds: String = pakpak_key.get_value("SubCommands")?;
        assert_eq!(sub_cmds, "Pakpak.Open;Pakpak.ExtractHere;Pakpak.ExtractTo");
        let mui: String = pakpak_key.get_value("MUIVerb")?;
        assert_eq!(mui, "Pakpak");

        let eh_cmd_k = hkcu.open_subkey_with_flags(
            r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak\shell\Pakpak.ExtractHere\command",
            KEY_READ,
        )?;
        let eh_cmd: String = eh_cmd_k.get_value("")?;
        assert!(eh_cmd.ends_with(r#"--extract-here "%1""#) && eh_cmd.starts_with('"'), "cmd={eh_cmd}");

        let bg_cmd_k = hkcu.open_subkey_with_flags(
            r"Software\Classes\Directory\Background\shell\Pakpak\command",
            KEY_READ,
        )?;
        let bg_cmd: String = bg_cmd_k.get_value("")?;
        assert!(bg_cmd.ends_with(r#"--compress-here "%V""#), "bg_cmd={bg_cmd}");

        // Disable just extract-here: subkey removed and SubCommands pruned, others untouched
        let opts2 = ContextMenuOptions { extract_here: false, ..opts };
        let st2 = shell_menu::apply(&opts2)?;
        assert!(!st2.extract_here && st2.extract_to && st2.open_item);
        assert!(hkcu
            .open_subkey_with_flags(
                r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak\shell\Pakpak.ExtractHere",
                KEY_READ,
            )
            .is_err());
        let pk2 = hkcu.open_subkey_with_flags(
            r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak",
            KEY_READ,
        )?;
        let sc2: String = pk2.get_value("SubCommands")?;
        assert_eq!(sc2, "Pakpak.Open;Pakpak.ExtractTo");

        // Full unregister removes every key we created
        shell_menu::unregister_all()?;
        let st_off = shell_menu::status()?;
        assert!(!st_off.enabled);
        for p in [
            r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak",
            r"Software\Classes\*\shell\PakpakCompress",
            r"Software\Classes\Directory\shell\PakpakCompress",
            r"Software\Classes\Directory\Background\shell\Pakpak",
        ] {
            assert!(hkcu.open_subkey_with_flags(p, KEY_READ).is_err(), "leftover key: {p}");
        }
        Ok(())
    })();

    let _ = shell_menu::unregister_all();
    let zip_after = read_zip_registry_default();
    assert_eq!(zip_before, zip_after, "context menu registration must never alter .zip default");
    result.unwrap();
}

#[cfg(windows)]
#[test]
fn uninstall_cleanup_and_reregistration_roundtrip() {
    let _guard = hkcu_test_guard();
    use pakpak_lib::types::ContextMenuOptions;
    use pakpak_lib::{shell_menu, win32, win_assoc};
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let zip_before = read_zip_registry_default();
    let zip_hkcu_path = r"Software\Classes\.zip";
    let orig_zip_hkcu_default: Option<String> = hkcu
        .open_subkey_with_flags(zip_hkcu_path, KEY_READ)
        .ok()
        .and_then(|k| k.get_value::<String, _>("").ok());

    let result: pakpak_lib::errors::AppResult<()> = (|| {
        // Ensure baseline registered state so roundtrip is deterministic
        win_assoc::ensure_registered()?;
        shell_menu::apply(&ContextMenuOptions {
            enabled: true,
            compress_item: true,
            background_item: true,
            ..ContextMenuOptions::default()
        })?;
        shell_menu::unregister_all()?;
        win_assoc::unregister_all()?;

        // All Pakpak ProgIDs, OpenWithProgids values, Capabilities, RegisteredApplications, menus removed
        assert!(hkcu.open_subkey(r"Software\Classes\Pakpak.zip").is_err());
        assert!(hkcu.open_subkey(r"Software\Classes\Pakpak.cpio").is_err());
        assert!(hkcu.open_subkey(r"Software\Pakpak\Capabilities").is_err());
        assert!(hkcu.open_subkey(r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak").is_err());
        assert!(hkcu.open_subkey(r"Software\Classes\*\shell\PakpakCompress").is_err());
        if let Ok(ra) = hkcu.open_subkey_with_flags(r"Software\RegisteredApplications", KEY_READ) {
            assert!(ra.get_value::<String, _>("Pakpak").is_err());
        }
        // After uninstall cleanup Pakpak must no longer be the effective handler for .zip
        assert_ne!(win32::effective_prog_id(".zip"), "Pakpak.zip", "Pakpak must be removed as .zip handler after uninstall cleanup");

        // Re-registering restores our non-default OpenWith/ProgID/Capabilities footprint cleanly
        win_assoc::ensure_registered()?;
        assert!(hkcu.open_subkey(r"Software\Classes\Pakpak.zip\shell\open\command").is_ok());
        assert!(hkcu.open_subkey(r"Software\Pakpak\Capabilities\FileAssociations").is_ok());
        Ok(())
    })();

    // Always restore standard non-context-menu startup footprint and exact original HKCU .zip default string
    let _ = shell_menu::unregister_all();
    let _ = win_assoc::ensure_registered();
    if let Ok((k, _)) = hkcu.create_subkey(zip_hkcu_path) {
        let _ = k.delete_value("");
        if let Some(v) = &orig_zip_hkcu_default {
            let _ = k.set_value("", v);
        }
    }
    assert_eq!(read_zip_registry_default(), zip_before, "HKCU .zip default must be restored identically after test");
    result.unwrap();
}

#[test]
fn archive_drag_out_extracts_selected_files_and_folders_without_duplicates() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let _ = write_sample_tree(&src);
    let archive_path = tmp.path().join("drag-sample.zip");
    let req = make_compress_req(
        vec![
            src.join("docs").to_string_lossy().to_string(),
            src.join("readme.md").to_string_lossy().to_string(),
        ],
        &archive_path,
        "zip",
    );
    compress_ok(&req);

    let store = SessionStore::new();
    let view = open_archive_session(&store, &archive_path.to_string_lossy(), None, "auto").unwrap();
    assert!(view.session_id.len() > 0);

    // 1. Selecting folder "docs" AND its descendant "docs/hello.txt" must dedupe to just the folder
    let st1 = tmp.path().join("staging-1");
    let items1 = pakpak_lib::engine::extract_for_drag(
        &store,
        &view.session_id,
        &["docs".to_string(), "docs/hello.txt".to_string(), "readme.md".to_string()],
        None,
        &st1,
    )
    .unwrap();
    assert_eq!(items1.len(), 2, "expected folder + readme.md, got {items1:?}");
    assert!(items1.iter().all(|p| p.parent() == Some(st1.as_path())));
    assert!(st1.join("docs").join("sub").join("data.bin").is_file());
    assert!(st1.join("docs").join("hello.txt").is_file());
    assert!(st1.join("readme.md").is_file());

    // 2. Selecting two nested files from inside a subfolder without parent dir -> both exact paths returned
    let st2 = tmp.path().join("staging-2");
    let items2 = pakpak_lib::engine::extract_for_drag(
        &store,
        &view.session_id,
        &["docs/hello.txt".to_string(), "docs/sub/data.bin".to_string()],
        None,
        &st2,
    )
    .unwrap();
    assert_eq!(items2.len(), 2);
    assert!(st2.join("docs").join("hello.txt").is_file());
    assert!(st2.join("docs").join("sub").join("data.bin").is_file());

    // 3. Empty selection must be rejected cleanly and staging cleaned up by caller
    let st3 = tmp.path().join("staging-3");
    assert!(pakpak_lib::engine::extract_for_drag(&store, &view.session_id, &[], None, &st3).is_err());
    let err = pakpak_lib::engine::extract_for_drag(&store, &view.session_id,
        &["docs".into(), "missing".into()], None, &st3).unwrap_err();
    assert_eq!(err.code, "ENTRY_NOT_FOUND");
    assert_eq!(fs::read_dir(&st3).unwrap().count(), 0);
    fs::write(st3.join("unrelated"), b"keep").unwrap();
    let err = pakpak_lib::engine::extract_for_drag(&store, &view.session_id, &["docs".into()], None, &st3).unwrap_err();
    assert_eq!(err.code, "DRAG_STAGING_BUSY");
    assert_eq!(fs::read(st3.join("unrelated")).unwrap(), b"keep");
}

#[cfg(windows)]
#[test]
fn statuses_reflect_real_system_resolution_not_just_hkcu_string() {
    // Read-only check against whatever is currently in registry for .zip:
    let st = pakpak_lib::win_assoc::statuses().unwrap();
    let zip_row = st.iter().find(|r| r.ext == ".zip").unwrap();
    let eff = pakpak_lib::win32::effective_prog_id(".zip");
    if !eff.is_empty() && !eff.eq_ignore_ascii_case("Pakpak.zip") {
        assert!(!zip_row.is_default, ".zip resolves to {} in Windows, so is_default must be false (not falsely report Pakpak)", eff);
    }
}

#[cfg(windows)]
#[test]
fn drop_on_demand_does_not_extract_until_shell_requests_data_then_copies_to_target() {
    use windows::Win32::System::Com::{FORMATETC, IBindCtx};
    use windows::Win32::System::Ole::{IDropTarget, OleInitialize, OleUninitialize, DROPEFFECT, DROPEFFECT_COPY};
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName};

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("docs/sub")).unwrap();
    let payload_a = b"On-drop extraction payload A".repeat(30);
    fs::write(src.join("docs/hello.txt"), &payload_a).unwrap();
    fs::write(src.join("root.txt"), b"root payload").unwrap();
    for folder in ["a", "b"] {
        fs::create_dir_all(src.join(folder)).unwrap();
        fs::write(src.join(folder).join("同名.txt"), folder).unwrap();
    }

    let archive = tmp.path().join("ondemand.zip");
    let creq = make_compress_req(
        ["docs", "root.txt", "a", "b"].iter().map(|name| src.join(name).to_string_lossy().into_owned()).collect(),
        &archive, "zip",
    );
    compress_ok(&creq);

    let store = std::sync::Arc::new(SessionStore::new());
    let view = open_archive_session(&store, &archive.to_string_lossy(), None, "auto").unwrap();
    let staging = tmp.path().join("staging_empty");
    fs::create_dir_all(&staging).unwrap();
    let reporter = std::sync::Arc::new(ProgressReporter::for_test(
        "drag-ondemand-test", "extract", 0, std::sync::Arc::new(AtomicBool::new(false)),
    ));
    reporter.auto_finish.store(false, std::sync::atomic::Ordering::Relaxed);

    let state = pakpak_lib::dragout::new_drop_state(
        store.clone(), view.session_id.clone(),
        vec!["docs".into(), "docs/hello.txt".into(), "root.txt".into(), "a/同名.txt".into(), "b/同名.txt".into()],
        None, staging.clone(), reporter.clone(),
    ).unwrap();

    // 1. Before any drop: NO extraction has happened (staging is empty!)
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0, "drag start must NOT pre-extract");

    // 2. Early QueryGetData for virtual formats (what DragEnter does) must NOT extract either
    let data_object = pakpak_lib::dragout::make_drop_data_object(state.clone());
    let fmt_desc = FORMATETC { cfFormat: pakpak_lib::dragout::cf_filedescriptor(), ptd: std::ptr::null_mut(), dwAspect: 1, lindex: -1, tymed: 1 };
    let file_idx = state.descriptors.iter().position(|d| !d.is_dir).expect("at least one file descriptor") as i32;
    let fmt_contents = FORMATETC { cfFormat: pakpak_lib::dragout::cf_filecontents(), ptd: std::ptr::null_mut(), dwAspect: 1, lindex: file_idx, tymed: 4 };
    let fmt_contents_any = FORMATETC { cfFormat: pakpak_lib::dragout::cf_filecontents(), ptd: std::ptr::null_mut(), dwAspect: 1, lindex: -1, tymed: 4 };
    assert_eq!(unsafe { data_object.QueryGetData(&fmt_desc) }.0, 0, "FileGroupDescriptorW must be advertised");
    assert_eq!(unsafe { data_object.QueryGetData(&fmt_contents_any) }.0, 0, "FileContents stream must be advertised");
    assert_eq!(unsafe { data_object.QueryGetData(&fmt_contents) }.0, 0, "FileContents stream must be advertised for file index");
    // CF_HDROP must NOT be advertised (would make Explorer request real files during hover)
    let fmt_hdrop = FORMATETC { cfFormat: 15, ptd: std::ptr::null_mut(), dwAspect: 1, lindex: -1, tymed: 1 };
    assert_ne!(unsafe { data_object.QueryGetData(&fmt_hdrop) }.0, 0, "CF_HDROP must not be advertised by virtual drop object");
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0, "QueryGetData must NOT trigger extraction");
    let probe = FORMATETC { tymed: 13, ..fmt_contents };
    assert!(unsafe { data_object.GetData(&probe) }.is_err(), "hover must not read the archive");
    assert!(state.cached_result().is_none());

    // 3. Real Shell drop target for a destination folder -> Drop calls GetData -> extracts ON DEMAND
    unsafe { let _ = OleInitialize(Some(std::ptr::null_mut())); }
    let target_dir = tmp.path().join("target_folder");
    fs::create_dir_all(&target_dir).unwrap();
    let pstr = target_dir.to_string_lossy().replace('/', "\\");
    let wide: Vec<u16> = pstr.encode_utf16().chain(std::iter::once(0)).collect();
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(windows::core::PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }
        .expect("bind target IShellItem");
    let drop_target: IDropTarget = unsafe { item.BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject) }
        .expect("bind shell IDropTarget");

    let mut effect = DROPEFFECT(DROPEFFECT_COPY.0);
    let pt = windows::Win32::Foundation::POINTL { x: 10, y: 10 };
    let ks = MODIFIERKEYS_FLAGS(1);
    unsafe { drop_target.DragEnter(&data_object, ks, pt, &mut effect) }.expect("DragEnter");
    assert!(effect.0 != 0, "shell refused virtual files at DragEnter");
    // Still no extraction after DragEnter/DragOver (metadata-only virtual formats)
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0, "DragEnter must NOT extract");
    assert!(state.cached_result().is_none(), "DragEnter must NOT trigger archive extraction");
    state.begin_drop();
    unsafe { drop_target.Drop(&data_object, ks, pt, &mut effect) }.expect("Drop");

    // 4. After Drop: files extracted to staging AND copied by shell into target folder
    assert!(staging.join("docs").join("hello.txt").is_file(), "staging extraction missing after drop");
    assert_eq!(fs::read(target_dir.join("docs").join("hello.txt")).unwrap(), payload_a, "nested file not copied to target");
    assert_eq!(fs::read(target_dir.join("root.txt")).unwrap(), b"root payload", "root file not copied to target");
    assert!(target_dir.join("docs/sub").is_dir());
    assert!(!target_dir.join("hello.txt").exists());
    assert_eq!(fs::read(target_dir.join("同名.txt")).unwrap(), b"a");
    assert_eq!(fs::read(target_dir.join("同名 (1).txt")).unwrap(), b"b");
    // A later stream request must surface a vanished temporary file, even
    // though the extraction itself was cached as successful.
    let member = state.descriptors[file_idx as usize].entry_path.as_ref().unwrap();
    fs::remove_file(staging.join(member)).unwrap();
    assert!(unsafe { data_object.GetData(&probe) }.is_err());
    assert_eq!(state.cached_result().unwrap().unwrap_err().0, "DRAG_STREAM");
    drop((drop_target, item, data_object));
    unsafe { OleUninitialize(); }
}

#[cfg(windows)]
#[test]
fn drop_on_demand_cancel_extracts_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("data.txt"), b"cancel test").unwrap();
    let archive = tmp.path().join("cancel.zip");
    let creq = make_compress_req(vec![src.join("data.txt").to_string_lossy().to_string()], &archive, "zip");
    compress_ok(&creq);

    let store = std::sync::Arc::new(SessionStore::new());
    let view = open_archive_session(&store, &archive.to_string_lossy(), None, "auto").unwrap();
    let staging = tmp.path().join("staging_cancel");
    fs::create_dir_all(&staging).unwrap();
    let reporter = std::sync::Arc::new(ProgressReporter::for_test(
        "drag-cancel-test", "extract", 0, std::sync::Arc::new(AtomicBool::new(false)),
    ));
    reporter.auto_finish.store(false, std::sync::atomic::Ordering::Relaxed);
    let state = pakpak_lib::dragout::new_drop_state(
        store.clone(), view.session_id.clone(), vec!["data.txt".into()], None, staging.clone(), reporter.clone(),
    ).unwrap();
    let data_object = pakpak_lib::dragout::make_drop_data_object(state.clone());
    // Metadata query only (drag cancelled without dropping) -> nothing extracted
    let fmt = windows::Win32::System::Com::FORMATETC { cfFormat: pakpak_lib::dragout::cf_filedescriptor(), ptd: std::ptr::null_mut(), dwAspect: 1, lindex: -1, tymed: 1 };
    assert_eq!(unsafe { data_object.QueryGetData(&fmt) }.0, 0);
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
    assert!(state.cached_result().is_none(), "cancelled drag must not have extracted anything");
    reporter.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    state.begin_drop();
    let contents = windows::Win32::System::Com::FORMATETC {
        cfFormat: pakpak_lib::dragout::cf_filecontents(), lindex: 0, tymed: 13, ..fmt
    };
    assert!(unsafe { data_object.GetData(&contents) }.is_err());
    assert_eq!(state.cached_result().unwrap().unwrap_err().0, "CANCELLED");
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
}
