//! Private stdio transport to the account owner's isolated browser.
use serde::Deserialize;
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const WORKER: &str = include_str!("browser.py");
const MAX_LINE: usize = 34 * 1024 * 1024;

#[derive(Deserialize, Default)]
pub(crate) struct Receipt {
    #[serde(default)]
    pub submitting: bool,
    pub authenticated: Option<bool>,
    pub workspace: Option<bool>,
    pub ready: Option<bool>,
    pub baseline: Option<Value>,
    pub sequence: Option<u64>,
    pub delta: Option<String>,
    #[serde(skip)]
    pub confirm: Option<tokio::sync::oneshot::Sender<()>>,
    pub session: Option<Session>,
    pub thread: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub status: Option<u16>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Session {
    pub cookie: Option<String>,
    pub expires_at: Option<i64>,
}

use crate::domain::muse::BrowserFailure as Failure;

async fn next_line(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Vec<u8>>, Failure> {
    let mut bytes = Vec::new();
    loop {
        let slice = reader
            .fill_buf()
            .await
            .map_err(|_| Failure::new(502, "Muse worker pipe closed"))?;
        if slice.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err(Failure::new(502, "Incomplete Muse worker message"))
            };
        }
        let newline = slice.iter().position(|b| *b == b'\n');
        let size = newline.unwrap_or(slice.len());
        if size > MAX_LINE.saturating_sub(bytes.len()) {
            return Err(Failure::new(502, "Muse worker output exceeded its limit"));
        }
        bytes.extend_from_slice(&slice[..size]);
        reader.consume(size + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(Some(bytes));
        }
    }
}

pub(crate) async fn run(
    command: Value,
    progress: tokio::sync::mpsc::Sender<Receipt>,
    mut cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<Value, Failure> {
    let worker = WORKER;
    #[cfg(test)]
    let worker = if command["_fixture"] == true {
        include_str!("../../../tests/muse/stdio_fixture.py")
    } else {
        worker
    };
    let mut child = Command::new("python3")
        .args(["-I", "-c", worker])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Failure::new(503, "Muse Web requires Python Playwright and Chromium"))?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let operation = async {
        stdin
            .write_all(&serde_json::to_vec(&command).expect("worker command"))
            .await
            .map_err(|_| Failure::new(502, "Muse worker input closed"))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|_| Failure::new(502, "Muse worker input closed"))?;
        let mut result = None;
        let mut failure = None;
        let mut cancelling = false;
        loop {
            let next = next_line(&mut stdout);
            tokio::pin!(next);
            let line = tokio::select! {
                line=&mut next=>line?,
                _=cancel.changed(), if !cancelling=>{
                    cancelling=true;
                    let _=stdin.write_all(b"cancel\n").await;
                    tokio::time::timeout(Duration::from_secs(5),next).await.map_err(|_|Failure::new(409,"Muse cancellation timed out"))??
                }
            };
            let Some(line) = line else { break };
            let mut receipt: Receipt = serde_json::from_slice(&line)
                .map_err(|_| Failure::new(502, "Invalid Muse worker response"))?;
            if let Some(message) = receipt.error.take() {
                failure = Some(Failure::new(receipt.status.unwrap_or(502), message));
            }
            if let Some(value) = receipt.result.take() {
                result = Some(value);
            }
            let confirm = if receipt.submitting && command["confirmSubmit"] == true {
                let (send, recv) = tokio::sync::oneshot::channel();
                receipt.confirm = Some(send);
                Some(recv)
            } else {
                None
            };
            if receipt.authenticated.is_some()
                || receipt.workspace.is_some()
                || receipt.ready.is_some()
                || receipt.submitting
                || receipt.thread.is_some()
                || receipt.session.is_some()
                || receipt.delta.is_some()
            {
                progress
                    .send(receipt)
                    .await
                    .map_err(|_| Failure::new(409, "Muse operation was cancelled"))?;
            }
            if let Some(confirm) = confirm {
                confirm
                    .await
                    .map_err(|_| Failure::new(409, "Muse submission was not confirmed"))?;
                if cancelling || *cancel.borrow() {
                    return Err(Failure::new(409, "Muse task cancelled"));
                }
                stdin
                    .write_all(b"submit\n")
                    .await
                    .map_err(|_| Failure::new(502, "Muse worker input closed"))?;
            }
        }
        if !child.wait().await.is_ok_and(|status| status.success()) {
            return Err(Failure::new(502, "Muse worker exited unexpectedly"));
        }
        if let Some(error) = failure {
            return Err(error);
        }
        result.ok_or_else(|| Failure::new(502, "Muse worker did not return a result"))
    };
    tokio::time::timeout(Duration::from_secs(540), operation)
        .await
        .map_err(|_| Failure::new(504, "Muse operation timed out"))?
}
