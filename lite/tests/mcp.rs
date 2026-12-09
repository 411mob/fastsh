use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

fn temp() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "fastsh-lite-mcp-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}
use std::time::{SystemTime, UNIX_EPOCH};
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
        let (mut s, _) = listener.accept().unwrap();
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
        let (mut stream, _) = listener.accept().unwrap();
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
        let (mut stream, _) = listener.accept().unwrap();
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
    let start = std::time::Instant::now();
    let result = call_with_root(
        "run_batch",
        json!({"cmds":["sleep 0.3; echo first", "sleep 0.3; echo second", "sleep 0.3; echo third"]}),
        &root,
    );
    let elapsed = start.elapsed();
    assert!(!err(result.clone()), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        elapsed < std::time::Duration::from_millis(800),
        "{elapsed:?}"
    );
    assert!(text.find("first").unwrap() < text.find("second").unwrap());
    assert!(text.find("second").unwrap() < text.find("third").unwrap());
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
