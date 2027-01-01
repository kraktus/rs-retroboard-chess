use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    process::{Child, Command, Stdio},
};

use crate::cli::Source;

pub(crate) struct Stream {
    pub(crate) reader: Box<dyn BufRead>,
    children: Vec<Child>,
}

impl Stream {
    pub(crate) fn open(source: &Source) -> Result<Self, String> {
        match source {
            Source::Url(url) => {
                let mut curl = Command::new("curl")
                    .args(["-fsSL", "--retry", "3", "-H", "Accept-Encoding: identity"])
                    .arg(url)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit())
                    .spawn()
                    .map_err(|e| format!("failed to spawn curl: {e}"))?;
                let stdout = curl
                    .stdout
                    .take()
                    .ok_or_else(|| "failed to capture curl stdout".to_string())?;
                let reader: Box<dyn BufRead> = if url.ends_with(".zst") {
                    let decoder = zstd::stream::read::Decoder::new(stdout)
                        .map_err(|e| format!("failed to initialize zstd decoder: {e}"))?;
                    Box::new(BufReader::new(decoder))
                } else {
                    Box::new(BufReader::new(stdout))
                };
                Ok(Self {
                    reader,
                    children: vec![curl],
                })
            }
            Source::File(path) => {
                if path.as_os_str() == "-" {
                    return Ok(Self {
                        reader: Box::new(BufReader::new(io::stdin())),
                        children: Vec::new(),
                    });
                }
                let file = File::open(path)
                    .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
                let reader: Box<dyn BufRead> = if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zst"))
                {
                    let decoder = zstd::stream::read::Decoder::new(file)
                        .map_err(|e| format!("failed to initialize zstd decoder: {e}"))?;
                    Box::new(BufReader::new(decoder))
                } else {
                    Box::new(BufReader::new(file))
                };
                Ok(Self {
                    reader,
                    children: Vec::new(),
                })
            }
        }
    }

    pub(crate) fn wait_children(&mut self) -> Result<(), String> {
        let children = std::mem::take(&mut self.children);
        for mut child in children {
            let status = child
                .wait()
                .map_err(|e| format!("failed waiting for child process: {e}"))?;
            if !status.success() {
                return Err(format!("child process failed with status {status}"));
            }
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
