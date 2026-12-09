use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

fn temp() -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("fastsh-lite-mcp-{}-{seq}", std::process::id()));
        match fs::create_dir(&p) {
            Ok(()) => return p,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("create temp directory: {e}"),
        }
    }
}
fn accept_bounded(listener: &TcpListener) -> Option<std::net::TcpStream> {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return Some(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("accept: {e}"),
        }
    }
}
fn call_with_root(tool: &str, args: Value, root: &Path) -> Value {
    call_with_root_env(tool, args, root, &[])
}
fn call_with_root_env(tool: &str, args: Value, root: &Path, envs: &[(&str, &str)]) -> Value {
    let mut c = Command::new(env!("CARGO_BIN_EXE_fastsh-lite"))
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("FASTSH_LITE_CACHE_DIR", root.join("cache"))
        .envs(envs.iter().copied())
        .spawn()
        .unwrap();
    let mut input = c.stdin.take().unwrap();
    writeln!(input,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(input,"{}",json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":args}})).unwrap();
    drop(input);
    let mut result = Value::Null;
    for line in BufReader::new(c.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
    {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v["id"] == 2 {
                result = v;
                break;
            }
        }
    }
    let _ = c.wait();
    result["result"].clone()
}
#[test]
fn tools_list_has_three_flat_tools() {
    let root = temp();
    let mut c = Command::new(env!("CARGO_BIN_EXE_fastsh-lite"))
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut i = c.stdin.take().unwrap();
    writeln!(i,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    writeln!(
        i,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        i,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})
    )
    .unwrap();
    drop(i);
    let out = std::io::read_to_string(c.stdout.take().unwrap()).unwrap();
    let _ = c.wait();
    let messages: Vec<Value> = out
        .lines()
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .collect();
    let initialize = messages.iter().find(|v| v["id"] == 1).unwrap();
    assert!(initialize["result"]["capabilities"]["tools"].is_object());
    let row = messages.iter().find(|v| v["id"] == 2).unwrap();
    let mut names: Vec<_> = row["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, vec!["digest", "fetch", "run_batch"]);
    assert!(!row.to_string().contains("anyOf"));
    assert!(!row.to_string().contains("oneOf"));
}
fn err(v: Value) -> bool {
    v["isError"] == true
}
#[test]
fn digest_lines_and_find() {
    let r = temp();
    let text = (1..=200).map(|n| format!("row {n}\n")).collect::<String>();
    fs::write(r.join("rows.txt"), text).unwrap();
    let v = call_with_root("digest", json!({"path":"rows.txt","lines":"10-12"}), &r);
    let s = v["content"][0]["text"].as_str().unwrap();
    assert!(s.contains("row 10") && s.contains("row 12") && !s.contains("row 9\n"));
    let v = call_with_root("digest", json!({"path":"rows.txt","find":"row 88"}), &r);
    let found = v["content"][0]["text"].as_str().unwrap();
    assert!(found.contains("L86-90") && found.contains("row 88"));
}
#[test]
fn digest_rejects_paths_and_oversize() {
    let r = temp();
    let outside = temp();
    fs::write(outside.join("x"), "x").unwrap();
    fs::write(r.join("f"), "inside").unwrap();
    fs::write(r.join("regular"), "x").unwrap();
    fs::write(r.join("intended"), "x").unwrap();
    let sibling = PathBuf::from(format!("{}2", r.display()));
    fs::create_dir_all(&sibling).unwrap();
    fs::write(sibling.join("f"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("x"), r.join("link")).unwrap();
    let too = r.join("large");
    fs::write(&too, vec![0u8; 8 * 1024 * 1024 + 1]).unwrap();
    for p in [
        outside.join("x"),
        PathBuf::from("../x"),
        r.join("link"),
        sibling.join("f"),
        PathBuf::from("regular/../intended/f"),
        too,
    ] {
        assert!(
            err(call_with_root("digest", json!({"path":p}), &r)),
            "{}",
            p.display()
        );
    }
}
#[test]
fn fetch_blocks_private_ips_and_allows_loopback() {
    let r = temp();
    for url in [
        "http://169.254.169.254/",
        "http://10.0.0.1/",
        "http://192.168.1.1/",
    ] {
        assert!(
            err(call_with_root("fetch", json!({"url":url}), &r)),
            "{url}"
        );
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let t = thread::spawn(move || {
        let Some(mut s) = accept_bounded(&listener) else {
            return;
        };
        let mut b = [0; 1024];
        let _ = s.read(&mut b);
        let _=s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
    });
    let v = call_with_root("fetch", json!({"url":format!("http://{addr}/")}), &r);
    t.join().unwrap();
    assert_ne!(v["isError"], true);
}

fn long_markdown() -> String {
    (1..=360)
        .map(|line| match line {
            1 => "# Top\n".to_string(),
            180 => "## Middle Part\n".to_string(),
            354 => "## Tail Part\n".to_string(),
            _ => format!("Line {line}: {}\n", "x".repeat(60)),
        })
        .collect()
}

fn assert_structural_digest(result: Value) {
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Middle Part"), "{text}");
    assert!(text.contains("Tail Part"), "{text}");
    assert!(text.contains("180"), "{text}");
    assert!(text.contains("354"), "{text}");
    assert!(text.contains('L'), "{text}");
    assert!(text.len() <= 16_384, "{} bytes", text.len());
}

#[test]
fn fetch_long_unfiltered_document_returns_structural_digest() {
    let root = temp();
    let body = long_markdown();
    assert!(body.len() > 16 * 1024);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let t = thread::spawn(move || {
        let Some(mut stream) = accept_bounded(&listener) else {
            return;
        };
        let mut request = [0; 1024];
        let _ = stream.read(&mut request);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/markdown\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
    });
    let result = call_with_root("fetch", json!({"url":format!("http://{addr}/")}), &root);
    t.join().unwrap();
    assert_structural_digest(result);
}

#[test]
fn digest_long_unfiltered_document_returns_structural_digest() {
    let root = temp();
    let body = long_markdown();
    assert!(body.len() > 16 * 1024);
    fs::write(root.join("long.md"), body).unwrap();
    assert_structural_digest(call_with_root("digest", json!({"path":"long.md"}), &root));
}

fn serve_markdown(body: String) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let Some(mut stream) = accept_bounded(&listener) else {
            return;
        };
        let mut request = [0; 1024];
        let _ = stream.read(&mut request);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/markdown\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
    });
    (format!("http://{addr}/"), handle)
}
#[test]
fn max_chars_truncation_for_fetch_and_digest() {
    let root = temp();
    let doc = "x".repeat(264);
    fs::write(root.join("doc.md"), &doc).unwrap();
    let (url, server) = serve_markdown(doc.clone());
    let r = call_with_root("fetch", json!({"url":url,"max_chars":32}), &root);
    server.join().unwrap();
    let text = r["content"][0]["text"].as_str().unwrap();
    assert_ne!(r["isError"], true);
    assert!(text.contains("[truncated"));
    let before = text.split("\n\n[truncated").next().unwrap();
    assert!(before.chars().count() <= 32 + 200, "{before}");
    let (url, server) = serve_markdown(doc.clone());
    let r = call_with_root("fetch", json!({"url":url,"max_chars":0}), &root);
    server.join().unwrap();
    assert!(r["content"][0]["text"].as_str().unwrap().contains(&doc));
    let r = call_with_root("digest", json!({"path":"doc.md","max_chars":32}), &root);
    let text = r["content"][0]["text"].as_str().unwrap();
    assert_ne!(r["isError"], true);
    assert!(text.contains("[truncated"));
    let r = call_with_root("digest", json!({"path":"doc.md","max_chars":0}), &root);
    assert!(r["content"][0]["text"].as_str().unwrap().contains(&doc));
}
#[test]
fn configured_output_budget_keeps_structural_sections() {
    let root = temp();
    let body = (1..=360)
        .map(|n| match n {
            1 => "# Top".to_string(),
            180 => "## Middle Part".to_string(),
            354 => "## Tail Part".to_string(),
            _ => format!("Line {n}: {}", "x".repeat(20)),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (url, server) = serve_markdown(body);
    let fetch = call_with_root_env(
        "fetch",
        json!({"url":url}),
        &root,
        &[("FASTSH_MAX_OUTPUT_BYTES", "6000")],
    );
    server.join().unwrap();
    fs::write(
        root.join("long.md"),
        (1..=360)
            .map(|n| match n {
                1 => "# Top".to_string(),
                180 => "## Middle Part".to_string(),
                354 => "## Tail Part".to_string(),
                _ => format!("Line {n}: {}", "x".repeat(20)),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    for r in [
        fetch,
        call_with_root_env(
            "digest",
            json!({"path":"long.md"}),
            &root,
            &[("FASTSH_MAX_OUTPUT_BYTES", "6000")],
        ),
    ] {
        let t = r["content"][0]["text"].as_str().unwrap();
        assert!(t.len() <= 6000);
        for part in ["L180-353", "Middle Part", "L354-360", "Tail Part"] {
            assert!(t.contains(part), "{part}: {t}");
        }
    }
}

#[test]
fn fetch_strips_ansi_before_output_budget_and_preserves_payload() {
    let root = temp();
    let out = root.join("tmp");
    fs::create_dir_all(&out).unwrap();
    let payload = "x".repeat(6000);
    let body = format!("\x1b[31m{payload}\x1b[0m");
    assert_eq!(body.len(), 6009);
    let (url, server) = serve_markdown(body);
    let result = call_with_root_env(
        "fetch",
        json!({"url":url}),
        &root,
        &[
            ("FASTSH_MAX_OUTPUT_BYTES", "6000"),
            ("TMPDIR", out.to_str().unwrap()),
        ],
    );
    server.join().unwrap();
    assert_ne!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains('\x1b'));
    assert_eq!(text, payload);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn batch_zero_output_budget_spills_large_output() {
    let root = temp();
    let out = root.join("tmp");
    fs::create_dir_all(&out).unwrap();
    let r = call_with_root_env(
        "run_batch",
        json!({"cmds":["printf '%041000d' 0"]}),
        &root,
        &[
            ("FASTSH_MAX_OUTPUT_BYTES", "0"),
            ("TMPDIR", out.to_str().unwrap()),
        ],
    );
    assert_ne!(r["isError"], true);
    let text = r["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 8800);
    let path = text
        .split("full batch saved to: ")
        .nth(1)
        .and_then(|s| s.rsplit_once(']').map(|(p, _)| p))
        .unwrap()
        .trim();
    assert!(Path::new(path).exists(), "{path}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn batch_stream_spill_failure_preserves_diagnostics() {
    let root = temp();
    let missing_tmp = root.join("missing-tmp");
    let result = call_with_root_env(
        "run_batch",
        json!({"cmds":["printf 'FIRST_MARKER\\n'; head -c 600000 /dev/zero | tr '\\000' x; printf '\\nTAIL_MARKER\\n'"]}),
        &root,
        &[
            ("FASTSH_MAX_OUTPUT_BYTES", "8800"),
            ("TMPDIR", missing_tmp.to_str().unwrap()),
        ],
    );
    assert_ne!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("FIRST_MARKER"), "{text}");
    assert!(text.contains("stream spill create failed"), "{text}");
    assert!(text.contains("failed to save batch:"), "{text}");
    assert!(!text.contains("full batch saved to:"), "{text}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn batch_limits_reject_and_leave_no_spill_or_sentinel() {
    for (request, env) in [(Some(1), "8800"), (Some(100), "8800"), (None, "100")] {
        let root = temp();
        let out = root.join("tmp");
        fs::create_dir_all(&out).unwrap();
        let sentinel = root.join("sentinel");
        let cmd = ": > sentinel; printf '%041000d' 0";
        let mut args = json!({"cmds":[cmd]});
        if let Some(request) = request {
            args["max_output_bytes"] = json!(request);
        }
        let r = call_with_root_env(
            "run_batch",
            args,
            &root,
            &[
                ("FASTSH_MAX_OUTPUT_BYTES", env),
                ("TMPDIR", out.to_str().unwrap()),
            ],
        );
        assert_eq!(r["isError"], true);
        let error = r["content"][0]["text"].as_str().unwrap();
        assert!(error.contains("output budget"), "{error}");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        assert!(!sentinel.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
fn batch_spill_path(result: &Value) -> PathBuf {
    let text = result["content"][0]["text"].as_str().unwrap();
    let path = text
        .split("[batch output capped")
        .nth(1)
        .unwrap()
        .split("full batch saved to: ")
        .nth(1)
        .unwrap()
        .split("]")
        .next()
        .unwrap()
        .trim();
    PathBuf::from(path)
}

fn assert_only_final_spill(tmp: &Path, final_path: &Path) {
    let files: Vec<_> = fs::read_dir(tmp)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files, vec![final_path.to_path_buf()]);
}

#[test]
fn batch_large_dual_streams_preserve_final_spill() {
    let root = temp();
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let result = call_with_root_env(
        "run_batch",
        json!({"cmds":["head -c 9500000 /dev/zero; printf STDOUT_END_MARKER
; head -c 9500000 /dev/zero >&2; printf STDERR_END_MARKER
 >&2"]}),
        &root,
        &[
            ("FASTSH_MAX_OUTPUT_BYTES", "8800"),
            ("TMPDIR", tmp.to_str().unwrap()),
        ],
    );
    assert_ne!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 8800, "{} bytes", text.len());
    let spill = batch_spill_path(&result);
    assert!(spill.exists(), "{}", spill.display());
    assert!(fs::metadata(&spill).unwrap().len() >= 19_000_000);
    let full = fs::read_to_string(&spill).unwrap();
    assert!(full.contains("STDOUT_END_MARKER"));
    assert!(full.contains("STDERR_END_MARKER"));
    assert_only_final_spill(&tmp, &spill);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn batch_six_large_dual_stream_jobs_preserve_all_markers() {
    let root = temp();
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let cmds: Vec<String> = (0..6)
        .map(|i| {
            format!(
                "head -c 1100000 /dev/zero; printf JOB{i}_STDOUT_END
; head -c 1100000 /dev/zero >&2; printf JOB{i}_STDERR_END
 >&2"
            )
        })
        .collect();
    let result = call_with_root_env(
        "run_batch",
        json!({"cmds":cmds}),
        &root,
        &[
            ("FASTSH_MAX_OUTPUT_BYTES", "8800"),
            ("TMPDIR", tmp.to_str().unwrap()),
        ],
    );
    assert_ne!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 8800, "{} bytes", text.len());
    let spill = batch_spill_path(&result);
    assert!(spill.exists(), "{}", spill.display());
    let full = fs::read_to_string(&spill).unwrap();
    for i in 0..6 {
        assert!(
            full.contains(&format!("JOB{i}_STDOUT_END")),
            "job {i} stdout marker missing"
        );
        assert!(
            full.contains(&format!("JOB{i}_STDERR_END")),
            "job {i} stderr marker missing"
        );
        assert!(
            !full.contains(&format!("[{}ms · error]", i)),
            "job {i} failed"
        );
    }
    assert_only_final_spill(&tmp, &spill);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fetch_section_line_ranges_report_and_clamp() {
    let root = temp();
    let body = (1..=10)
        .map(|n| {
            if n == 7 {
                "## Real Section".to_string()
            } else {
                format!("Line {n}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    for (range, expected) in [
        ("7-10", "[showing lines 7-10 of 10"),
        ("12-13", "out of range"),
        ("1-3", "out of range"),
        ("5-8", "[showing lines 7-8 of 10"),
    ] {
        let (url, server) = serve_markdown(body.clone());
        let r = call_with_root(
            "fetch",
            json!({"url":url,"section":"Real Section","lines":range}),
            &root,
        );
        server.join().unwrap();
        let t = r["content"][0]["text"].as_str().unwrap();
        assert_ne!(r["isError"], true);
        assert!(t.contains(expected), "{expected}: {t}");
    }
}
#[test]
fn digest_fifo_returns_error_without_blocking() {
    let root = temp();
    let name = std::ffi::CString::new(root.join("f.fifo").as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let r = root.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(call_with_root("digest", json!({"path":"f.fifo"}), &r));
    });
    assert!(err(rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()));
}
#[test]
fn digest_accepts_only_directory_parent_traversal() {
    let root = temp();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("regular"), "x").unwrap();
    fs::write(root.join("doc.md"), "doc").unwrap();
    std::os::unix::fs::symlink("sub", root.join("link")).unwrap();
    assert!(!err(call_with_root(
        "digest",
        json!({"path":"sub/../doc.md"}),
        &root
    )));
    for path in [
        "regular/../doc.md",
        "link/../doc.md",
        "missing/../doc.md",
        "../outside",
    ] {
        assert!(
            err(call_with_root("digest", json!({"path":path}), &root)),
            "{path}"
        );
    }
}

#[test]
fn run_batch_runs_in_parallel_and_preserves_order() {
    let root = temp();
    let ready = root.join("ready");
    fs::create_dir_all(&ready).unwrap();
    let commands: Vec<String> = ["first", "second", "third"]
        .iter()
        .enumerate()
        .map(|(i, label)| format!("touch ready/{i}; while [ $(find ready -type f | wc -l) -lt 3 ]; do sleep 0.02; done; echo {label}"))
        .collect();
    let result = call_with_root_env(
        "run_batch",
        json!({"cmds":commands,"timeout_ms":3000}),
        &root,
        &[],
    );
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("timed out"), "{text}");
    let output_lines: Vec<_> = text
        .lines()
        .filter(|line| !line.starts_with("=== ["))
        .collect();
    let result_lines: Vec<_> = output_lines
        .into_iter()
        .filter(|line| ["first", "second", "third"].contains(line))
        .collect();
    assert_eq!(result_lines, vec!["first", "second", "third"]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn run_batch_caps_and_spills_utf8_output() {
    let root = temp();
    let result = call_with_root(
        "run_batch",
        json!({"cmds":["for i in {1..400}; do echo 日本語テスト行 $i; done"]}),
        &root,
    );
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 8800, "{} bytes", text.len());
    assert!(text.contains("fastsh-out-"), "{text}");
    let spill = text
        .split_whitespace()
        .find(|part| part.contains("fastsh-out-"))
        .unwrap();
    assert!(
        Path::new(spill.trim_matches(|c: char| !c.is_alphanumeric()
            && c != '/'
            && c != '-'
            && c != '_'
            && c != '.'))
        .exists(),
        "{spill}"
    );
}

#[test]
fn run_batch_hard_caps_output_at_8800() {
    let root = temp();
    let out = root.join("tmp");
    fs::create_dir_all(&out).unwrap();
    let result = call_with_root_env(
        "run_batch",
        json!({"cmds":["printf '%041984d' 0"],"max_output_bytes":20000}),
        &root,
        &[
            ("FASTSH_MAX_OUTPUT_BYTES", "20000"),
            ("TMPDIR", out.to_str().unwrap()),
        ],
    );
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 8800, "{} bytes", text.len());
    assert!(text.contains("8800B"), "{text}");
    assert!(text.contains("full batch saved to:"), "{text}");
    let spill = text
        .split("full batch saved to: ")
        .nth(1)
        .unwrap()
        .split(']')
        .next()
        .unwrap()
        .trim();
    assert!(Path::new(spill).exists(), "{spill}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn run_batch_closes_open_fence_before_next_job() {
    let root = temp();
    let result = call_with_root(
        "run_batch",
        json!({"cmds":["printf '```md\\n日本語\\n'","printf 'normal output\\n'"]}),
        &root,
    );
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    let mut in_fence = false;
    let mut fence_lines = 0;
    let mut footers = 0;
    let mut saw_second_heading = false;
    for line in text.lines() {
        if line.starts_with("```") {
            in_fence = !in_fence;
            fence_lines += 1;
        }
        if line.starts_with("=== [2]") {
            assert!(!in_fence, "job 2 heading is inside a fence: {text}");
            saw_second_heading = true;
        }
        if line.contains("· external]") {
            assert!(!in_fence, "timing footer is inside a fence: {text}");
            footers += 1;
        }
    }
    assert!(!in_fence, "unclosed fence: {text}");
    assert_eq!(fence_lines, 2, "{text}");
    assert_eq!(footers, 2, "{text}");
    assert!(saw_second_heading, "{text}");
    assert!(text.contains("normal output"), "{text}");
}

#[test]
fn run_batch_fenced_output_respects_budgets() {
    let root = temp();
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let fixture = format!("```md\n{}```\n", "日本語コード行\n".repeat(1800));
    fs::write(root.join("fenced.md"), fixture).unwrap();
    for budget in [1000, 8800] {
        let result = call_with_root_env(
            "run_batch",
            json!({"cmds":["cat fenced.md"],"max_output_bytes":budget}),
            &root,
            &[("TMPDIR", tmp.to_str().unwrap())],
        );
        assert!(!err(result.clone()), "{result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.len() <= budget + 300, "{} bytes", text.len());
        assert_eq!(text.matches("```").count() % 2, 0);
        if let Some(footer) = text.split("full batch saved to: ").nth(1) {
            let spill = footer.split("]").next().unwrap().trim();
            assert!(PathBuf::from(spill).exists(), "{spill}");
            fs::remove_file(spill).unwrap();
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn run_batch_timeout_reaps_processes_and_keeps_other_output() {
    let root = temp();
    let result = call_with_root(
        "run_batch",
        json!({"cmds":["sleep 30 & echo $! > child.pid; echo $$ > parent.pid; wait", "echo ok"], "timeout_ms":500}),
        &root,
    );
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("ok"), "{text}");
    for file in ["child.pid", "parent.pid"] {
        let pid: i32 = fs::read_to_string(root.join(file))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } != 0 {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "pid {pid} still exists");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
}

#[test]
fn run_batch_times_out_when_child_holds_pipes_after_parent_exits() {
    let root = temp();
    let start = std::time::Instant::now();
    let result = call_with_root(
        "run_batch",
        json!({"cmds":["sleep 2 & echo $! > child.pid; exit 0", "echo ok"], "timeout_ms":150}),
        &root,
    );
    let elapsed = start.elapsed();
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("ok"), "{text}");
    assert!(text.contains("timed out"), "{text}");
    assert!(
        elapsed >= std::time::Duration::from_millis(150)
            && elapsed < std::time::Duration::from_secs(2),
        "{elapsed:?}"
    );
    let pid: i32 = fs::read_to_string(root.join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "pid {pid} still exists");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

#[test]
fn run_batch_cwd_is_fenced_to_directories() {
    let root = temp();
    let outside = temp();
    fs::create_dir(root.join("sub")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    for cwd in ["../", "link", "missing", "regular"] {
        if cwd == "regular" {
            fs::write(root.join("regular"), "x").unwrap();
        }
        assert!(
            err(call_with_root(
                "run_batch",
                json!({"cmds":["pwd"], "cwd":cwd}),
                &root
            )),
            "{cwd}"
        );
    }
    let ok = call_with_root("run_batch", json!({"cmds":["pwd"], "cwd":"sub"}), &root);
    assert!(!err(ok.clone()), "{ok}");
    assert!(ok["content"][0]["text"].as_str().unwrap().contains("/sub"));
}

#[test]
fn digest_parent_traversal_within_root_succeeds() {
    let root = temp();
    fs::create_dir_all(root.join("sub/nested")).unwrap();
    fs::write(root.join("doc.md"), "inside root").unwrap();
    let result = call_with_root("digest", json!({"path":"sub/nested/../../doc.md"}), &root);
    assert!(!err(result.clone()), "{result}");
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("inside root"));
}
