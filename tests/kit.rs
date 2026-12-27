//! Checks the test kit itself. Needs `tests/kit/setup.sh` to have run.

#[path = "kit/server.rs"]
mod server;

use server::{Server, get};

#[test]
#[ignore = "needs the test kit"]
fn healthy_server_starts_answers_and_stops() {
    let server = Server::start("kit-healthy", &["--jinja"]);
    let port = server.port();
    let reply = get(port, "/health").expect("a reply from /health");
    assert!(reply.contains(r#"{"status":"ok"}"#), "{reply}");
    assert!(reply.contains("Server: llama.cpp"), "{reply}");
    server.stop();
    assert!(
        get(port, "/health").is_none(),
        "the server is still answering"
    );
}
