use super::*;
use std::{
    io::{BufRead, BufReader, Read},
    net::{SocketAddr, TcpStream},
    process::{Child, Command as ProcessCommand, Stdio},
};

struct ServerProcess(Child, PathBuf);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = fs::remove_dir_all(&self.1);
    }
}

#[test]
fn local_api_protects_the_queue_and_streams_updates() {
    let root = std::env::temp_dir().join(format!("drift-api-{}", Uuid::new_v4().simple()));
    fs::create_dir(&root).unwrap();
    let token_file = root.join("api.token");
    let child = ProcessCommand::new(std::env::current_exe().unwrap())
        .args([
            "--nocapture",
            "--ignored",
            "--exact",
            "local_api::tests::serve_fixture_process",
        ])
        .env("DRIFT_API_TEST_DIRECTORY", &root)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = ServerProcess(child, root);
    let mut output = BufReader::new(server.0.stdout.take().unwrap());
    let (startup, endpoint) = std::sync::mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        for line in (&mut output).lines().map_while(Result::ok) {
            if let Some(start) = line.find('{')
                && let Ok(address) = serde_json::from_str::<Value>(&line[start..])
                && address.get("address").is_some()
            {
                let _ = startup.send(address);
                break;
            }
        }
    });
    let information = endpoint.recv_timeout(Duration::from_secs(20)).unwrap();
    reader.join().unwrap();
    let address: SocketAddr = information["address"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
    let secret = fs::read_to_string(&token_file).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            token_file.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let token_header = format!("Authorization: Bearer {}\r\n", secret.trim());
    let send = |method: &str, path: &str, headers: &str, body: &str| {
        let mut connection = connect(address);
        write!(connection, "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{headers}\r\n{body}").unwrap();
        let mut output = String::new();
        connection.read_to_string(&mut output).unwrap();
        output
    };
    assert!(send("GET", "/v1/jobs", "", "").starts_with("HTTP/1.1 401"));
    let cross_origin = format!("{token_header}Origin: https://example.test\r\n");
    assert!(send("GET", "/v1/jobs", &cross_origin, "").starts_with("HTTP/1.1 403"));
    let body = r#"{"links":["https://example.test/file.zip"],"later":true}"#;
    let headers = format!(
        "{token_header}Content-Type: application/json\r\nContent-Length: {}",
        body.len()
    );
    assert!(send("POST", "/v1/jobs", &(headers + "\r\n"), body).starts_with("HTTP/1.1 201"));

    let mut events = connect(address);
    write!(
        events,
        "GET /v1/events HTTP/1.1\r\nHost: {address}\r\n{token_header}\r\n"
    )
    .unwrap();
    let mut events = BufReader::new(events);
    let first = read_event(&mut events);
    assert_eq!(first["jobs"][0]["status"], "Paused");
    let id = first["jobs"][0]["id"].as_str().unwrap();
    assert!(
        send("DELETE", &format!("/v1/jobs/{id}"), &token_header, "").starts_with("HTTP/1.1 200")
    );
    assert_eq!(read_event(&mut events)["jobs"], json!([]));
}

#[test]
#[ignore = "run by the local API integration fixture"]
fn serve_fixture_process() {
    let root = PathBuf::from(std::env::var_os("DRIFT_API_TEST_DIRECTORY").unwrap());
    let profile = Profile {
        directory: root.clone(),
        endpoint: root.clone(),
        portable: true,
    };
    run(
        profile,
        Options {
            port: 0,
            token_file: Some(root.join("api.token")),
        },
    )
    .map_err(|error| error.to_string())
    .unwrap();
}

fn connect(address: SocketAddr) -> TcpStream {
    let connection = TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    connection
}

fn read_event(events: &mut impl BufRead) -> Value {
    for line in events.lines() {
        let line = line.unwrap();
        if let Some(data) = line.strip_prefix("data: ") {
            return serde_json::from_str(data).unwrap();
        }
    }
    panic!("Event stream closed before the next queue update.")
}
