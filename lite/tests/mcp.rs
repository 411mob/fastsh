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
    let mut c = Command::new(env!("CARGO_BIN_EXE_fastsh-lite"))
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("FASTSH_LITE_CACHE_DIR", root.join("cache"))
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
fn tools_list_has_only_two_flat_tools() {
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
    assert_eq!(names, vec!["digest", "fetch"]);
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
