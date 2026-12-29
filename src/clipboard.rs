//! Clipboard text to and from the desktop, through the portal.

use std::io;
use std::os::fd::OwnedFd;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use ashpd::desktop::Session;
use ashpd::desktop::clipboard::{Clipboard as Portal, SetSelectionOptions};
use ashpd::desktop::remote_desktop::RemoteDesktop;
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::timeout;

use crate::Error;

/// In bytes. Browsers take no message over 256 KB, and it starts with one more byte.
pub const MAX_TEXT: usize = 256 * 1024 - 1;
/// Names for plain text, best first.
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
/// Password managers add this type to what they copy.
const SECRET_TYPE: &str = "x-kde-passwordManagerHint";
/// The program at the other end of a pipe may hang.
const PIPE_TIMEOUT: Duration = Duration::from_secs(2);

/// Text from the browser, and where to tell that programs can paste it now.
pub type Paste = (String, oneshot::Sender<()>);

pub struct Clipboard {
    pub portal: Portal,
    pub session: Arc<Session<RemoteDesktop>>,
}

impl Clipboard {
    /// Offers pasted text to the desktop, and reports what programs there copy. An empty text
    /// stands for something the browser does not get, such as a picture or a password.
    pub async fn run(
        self,
        mut pastes: mpsc::UnboundedReceiver<Paste>,
        copied: broadcast::Sender<String>,
    ) -> Result<(), Error> {
        let portal = &self.portal;
        let mut changes = pin!(
            portal
                .receive_selection_owner_changed::<RemoteDesktop>()
                .await?
        );
        let mut requests = pin!(portal.receive_selection_transfer::<RemoteDesktop>().await?);
        let mut offered = String::new();
        // GNOME offers a password again without its mark, once its owner is gone.
        let mut secret = String::new();
        let mut taking: Option<oneshot::Sender<()>> = None;
        loop {
            tokio::select! {
                change = changes.next() => {
                    let Some((_, change)) = change else { return Ok(()) };
                    if change.session_is_owner() == Some(true) {
                        if let Some(done) = taking.take() {
                            let _ = done.send(());
                        }
                        continue;
                    }
                    let types = change.mime_types();
                    let is_secret = types.iter().any(|t| t == SECRET_TYPE);
                    // Nobody watching means nobody to read it for.
                    if copied.receiver_count() == 0 && !is_secret {
                        continue;
                    }
                    let mut text = match text_type(types) {
                        Some(kind) => self.read(kind).await.unwrap_or_else(|e| {
                            eprintln!("cannot read the clipboard: {e}");
                            String::new()
                        }),
                        None => String::new(),
                    };
                    if is_secret {
                        secret = std::mem::take(&mut text);
                    } else if text == secret {
                        text.clear();
                    }
                    let _ = copied.send(text);
                }
                request = requests.next() => {
                    let Some((_, _, serial)) = request else { return Ok(()) };
                    if let Err(e) = self.write(serial, &offered).await {
                        eprintln!("cannot paste: {e}");
                    }
                }
                paste = pastes.recv() => {
                    let Some((text, done)) = paste else { return Ok(()) };
                    offered = text;
                    taking = Some(done);
                    let types = SetSelectionOptions::default().set_mime_types(&TEXT_TYPES);
                    if let Err(e) = portal.set_selection(&self.session, types).await {
                        eprintln!("cannot set the clipboard: {e}");
                        taking = None;
                    }
                }
            }
        }
    }

    async fn read(&self, kind: &str) -> Result<String, Error> {
        let fd = self.portal.selection_read(&self.session, kind).await?;
        let input = pipe::Receiver::from_owned_fd(OwnedFd::from(fd))?;
        let mut text = Vec::new();
        let limit = MAX_TEXT as u64 + 1;
        timeout(PIPE_TIMEOUT, input.take(limit).read_to_end(&mut text)).await??;
        if text.len() > MAX_TEXT {
            return Err("the text is too long".into());
        }
        Ok(String::from_utf8(text)?)
    }

    async fn write(&self, serial: u32, text: &str) -> Result<(), Error> {
        let fd = self.portal.selection_write(&self.session, serial).await?;
        let written = async {
            let mut output = pipe::Sender::from_owned_fd(OwnedFd::from(fd))?;
            timeout(PIPE_TIMEOUT, output.write_all(text.as_bytes())).await?
        };
        let written: io::Result<()> = written.await;
        self.portal
            .selection_write_done(&self.session, serial, written.is_ok())
            .await?;
        Ok(written?)
    }
}

/// The type to read text as, if there is text.
fn text_type(offered: &[String]) -> Option<&'static str> {
    TEXT_TYPES
        .into_iter()
        .find(|kind| offered.iter().any(|o| o == kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_best_text_type() {
        let pick = |types: &[&str]| {
            let types: Vec<_> = types.iter().map(|t| (*t).to_owned()).collect();
            text_type(&types)
        };
        assert_eq!(pick(&["text/plain", "UTF8_STRING"]), Some("UTF8_STRING"));
        assert_eq!(pick(&["text/html", "text/plain"]), Some("text/plain"));
        assert_eq!(pick(&["image/png"]), None);
    }
}
