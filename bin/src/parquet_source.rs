use std::{
    collections::VecDeque,
    fs::File,
    mem,
    ops::Range,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use arrow_array::{Array, RecordBatch, StringArray};
use bytes::Bytes;
use futures_util::{FutureExt, StreamExt, future::try_join_all};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use parquet::{
    arrow::{
        ParquetRecordBatchStreamBuilder, ProjectionMask,
        arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder},
        async_reader::{AsyncFileReader, ParquetRecordBatchStream},
    },
    errors::ParquetError,
    file::metadata::ParquetMetaDataReader,
    file::reader::ChunkReader,
};
use reqwest::{Client, header::RANGE};
use serde_json::Value;
use tokio::runtime::{Handle, Runtime};

use crate::{cli::Source, pgn::extract_lichess_game_id};

const HF_DATASET: &str = "Lichess/standard-chess-games";
const HF_BASE_URL: &str = "https://huggingface.co";
const MAX_CONCURRENT_RANGE_REQUESTS: usize = 8;
const MAX_BUFFERED_BYTES: usize = 5 * 1024 * 1024 * 1024;

#[derive(Default)]
struct RowChannelState {
    queue: VecDeque<Result<GameRow, String>>,
    queued_bytes: usize,
    producer_done: bool,
    receiver_closed: bool,
}

struct RowSender {
    state: Arc<(Mutex<RowChannelState>, Condvar)>,
}

impl RowSender {
    fn send(&self, item: Result<GameRow, String>) -> bool {
        let item_bytes = match &item {
            Ok(row) => {
                mem::size_of::<GameRow>()
                    + row.movetext.len()
                    + row.game_id.as_ref().map_or(0, String::len)
            }
            Err(error) => mem::size_of::<String>() + error.len(),
        };
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().expect("row channel mutex poisoned");
        while !state.receiver_closed
            && !state.queue.is_empty()
            && state.queued_bytes.saturating_add(item_bytes) > MAX_BUFFERED_BYTES
        {
            state = condvar.wait(state).expect("row channel mutex poisoned");
        }
        if state.receiver_closed {
            return false;
        }
        state.queued_bytes += item_bytes;
        state.queue.push_back(item);
        condvar.notify_all();
        true
    }
}

impl Drop for RowSender {
    fn drop(&mut self) {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().expect("row channel mutex poisoned");
        state.producer_done = true;
        condvar.notify_all();
    }
}

struct RowReceiver {
    state: Arc<(Mutex<RowChannelState>, Condvar)>,
}

impl RowReceiver {
    fn recv(&self) -> Option<Result<GameRow, String>> {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().expect("row channel mutex poisoned");
        loop {
            if let Some(item) = state.queue.pop_front() {
                let item_bytes = match &item {
                    Ok(row) => {
                        mem::size_of::<GameRow>()
                            + row.movetext.len()
                            + row.game_id.as_ref().map_or(0, String::len)
                    }
                    Err(error) => mem::size_of::<String>() + error.len(),
                };
                state.queued_bytes = state.queued_bytes.saturating_sub(item_bytes);
                condvar.notify_all();
                return Some(item);
            }
            if state.producer_done {
                return None;
            }
            state = condvar.wait(state).expect("row channel mutex poisoned");
        }
    }

    fn close(&self) {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().expect("row channel mutex poisoned");
        state.receiver_closed = true;
        state.queue.clear();
        state.queued_bytes = 0;
        condvar.notify_all();
    }
}

pub(crate) struct GameRow {
    pub(crate) game_id: Option<String>,
    pub(crate) movetext: String,
}

enum RecordBatchReader {
    Local(ParquetRecordBatchReader),
    Remote(ParquetRecordBatchStream<RemoteFile>),
}

impl RecordBatchReader {
    fn next_batch(&mut self, handle: &Handle) -> Option<Result<RecordBatch, String>> {
        match self {
            Self::Local(reader) => reader
                .next()
                .map(|result| result.map_err(|error| error.to_string())),
            Self::Remote(reader) => handle
                .block_on(async { reader.next().await })
                .map(|result| result.map_err(|error| error.to_string())),
        }
    }
}

#[derive(Clone)]
struct RemoteFile {
    client: Client,
    url: String,
    size: u64,
    download_bar: ProgressBar,
}

impl RemoteFile {
    async fn fetch(&self, range: Range<u64>) -> Result<Bytes, String> {
        if range.is_empty() {
            return Ok(Bytes::new());
        }
        let expected_length = usize::try_from(range.end - range.start)
            .map_err(|_| "range length does not fit in memory".to_string())?;
        let range_header = format!("bytes={}-{}", range.start, range.end - 1);
        let mut last_error = String::new();
        for attempt in 0..3 {
            let request = self.client.get(&self.url).header(RANGE, &range_header);
            match request.send().await {
                Ok(response) if response.status().is_success() => match response.bytes().await {
                    Ok(bytes) if bytes.len() == expected_length => {
                        self.download_bar.inc(bytes.len() as u64);
                        return Ok(bytes);
                    }
                    Ok(bytes) => {
                        last_error = format!(
                            "expected {expected_length} bytes from {}, got {}",
                            self.url,
                            bytes.len()
                        );
                    }
                    Err(error) => last_error = error.to_string(),
                },
                Ok(response) => {
                    last_error = format!("HTTP status {} from {}", response.status(), self.url);
                }
                Err(error) => last_error = error.to_string(),
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        Err(format!(
            "failed to fetch range {range_header} from {}: {last_error}",
            self.url
        ))
    }
}

impl AsyncFileReader for RemoteFile {
    fn get_bytes(
        &mut self,
        range: Range<u64>,
    ) -> futures_util::future::BoxFuture<'_, parquet::errors::Result<Bytes>> {
        async move { self.fetch(range).await.map_err(ParquetError::General) }.boxed()
    }

    fn get_byte_ranges(
        &mut self,
        ranges: Vec<Range<u64>>,
    ) -> futures_util::future::BoxFuture<'_, parquet::errors::Result<Vec<Bytes>>> {
        async move {
            let mut fetched = Vec::with_capacity(ranges.len());
            for batch in ranges.chunks(MAX_CONCURRENT_RANGE_REQUESTS) {
                let requests = batch.iter().cloned().map(|range| {
                    let file = self.clone();
                    async move { file.fetch(range).await.map_err(ParquetError::General) }
                });
                fetched.extend(try_join_all(requests).await?);
            }
            Ok(fetched)
        }
        .boxed()
    }

    fn get_metadata<'a>(
        &'a mut self,
        _options: Option<&'a parquet::arrow::arrow_reader::ArrowReaderOptions>,
    ) -> futures_util::future::BoxFuture<
        'a,
        parquet::errors::Result<Arc<parquet::file::metadata::ParquetMetaData>>,
    > {
        async move {
            let size = self.size;
            let metadata = ParquetMetaDataReader::new()
                .load_and_finish(self, size)
                .await?;
            Ok(Arc::new(metadata))
        }
        .boxed()
    }
}

#[derive(Clone)]
enum FileInput {
    Remote(RemoteFile),
    Local(PathBuf),
}

pub(crate) struct GamesSource {
    total_games: u64,
    receiver: Option<RowReceiver>,
    thread: Option<JoinHandle<()>>,
}

impl GamesSource {
    pub(crate) fn new(
        source: &Source,
        runtime: &Runtime,
        multi_progress: &MultiProgress,
    ) -> Result<Self, String> {
        let (info_sender, info_receiver) = mpsc::channel::<Result<u64, String>>();
        let channel_state = Arc::new((Mutex::new(RowChannelState::default()), Condvar::new()));
        let rows_sender = RowSender {
            state: channel_state.clone(),
        };
        let rows_receiver = RowReceiver {
            state: channel_state,
        };
        let handle = runtime.handle().clone();
        let source = source.clone();
        let multi_progress = multi_progress.clone();
        let thread = thread::Builder::new()
            .name("parquet-download".to_string())
            .spawn(move || {
                let mut worker = match WorkerSource::new(&source, &handle, &multi_progress) {
                    Ok(worker) => worker,
                    Err(error) => {
                        let _ = info_sender.send(Err(error));
                        return;
                    }
                };
                let total_games = worker.total_games();
                if info_sender.send(Ok(total_games)).is_err() {
                    return;
                }
                loop {
                    match worker.next_game() {
                        Ok(Some(row)) => {
                            if !rows_sender.send(Ok(row)) {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = rows_sender.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| format!("failed to spawn parquet download thread: {error}"))?;

        let total_games = match info_receiver.recv() {
            Ok(Ok(total_games)) => total_games,
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                let _ = thread.join();
                return Err("parquet download thread terminated unexpectedly".to_string());
            }
        };

        Ok(Self {
            total_games,
            receiver: Some(rows_receiver),
            thread: Some(thread),
        })
    }

    pub(crate) fn total_games(&self) -> u64 {
        self.total_games
    }

    pub(crate) fn next_game(&mut self) -> Result<Option<GameRow>, String> {
        match self
            .receiver
            .as_ref()
            .expect("receiver exists until drop")
            .recv()
        {
            Some(Ok(row)) => Ok(Some(row)),
            Some(Err(error)) => Err(error),
            None => Ok(None),
        }
    }
}

impl Drop for GamesSource {
    fn drop(&mut self) {
        if let Some(receiver) = self.receiver.take() {
            receiver.close();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct WorkerSource {
    files: Vec<FileInput>,
    next_file_index: usize,
    current_reader: Option<RecordBatchReader>,
    current_batch: Option<RecordBatch>,
    current_row: usize,
    total_games: u64,
    download_bar: Option<ProgressBar>,
    handle: Handle,
}

fn make_download_progress_bar(multi_progress: &MultiProgress) -> ProgressBar {
    let progress_bar = ProgressBar::new_spinner();
    progress_bar.set_style(
        ProgressStyle::with_template(
            "{spinner:.green} [{elapsed_precise}] {bytes} downloaded | {bytes_per_sec}",
        )
        .expect("valid download progress bar template"),
    );
    progress_bar.enable_steady_tick(Duration::from_millis(100));
    multi_progress.add(progress_bar)
}

fn set_download_bar_total(progress_bar: &ProgressBar, total_bytes: u64) {
    progress_bar.set_length(total_bytes.max(1));
    progress_bar.set_style(
        ProgressStyle::with_template(
            "{spinner:.green} [{elapsed_precise}] [{wide_bar:.green}] \
             {bytes}/{total_bytes} downloaded | {bytes_per_sec}",
        )
        .expect("valid download progress bar template"),
    );
}

fn projected_column_bytes(metadata: &parquet::file::metadata::ParquetMetaData) -> u64 {
    let schema = metadata.file_metadata().schema_descr();
    let selected: Vec<usize> = schema
        .columns()
        .iter()
        .enumerate()
        .filter(|(_, column)| {
            column
                .path()
                .parts()
                .last()
                .is_some_and(|name| name == "Site" || name == "movetext")
        })
        .map(|(index, _)| index)
        .collect();
    metadata
        .row_groups()
        .iter()
        .map(|row_group| {
            selected
                .iter()
                .map(|&index| row_group.column(index).compressed_size().max(0) as u64)
                .sum::<u64>()
        })
        .sum()
}

fn build_projected_reader<T>(
    builder: ParquetRecordBatchReaderBuilder<T>,
) -> Result<ParquetRecordBatchReader, String>
where
    T: ChunkReader + 'static,
{
    let projection = {
        let schema = builder.parquet_schema();
        ProjectionMask::columns(schema, ["Site", "movetext"])
    };
    builder
        .with_projection(projection)
        .build()
        .map_err(|error| format!("failed to build parquet reader: {error}"))
}

fn open_reader(input: &FileInput, handle: &Handle) -> Result<RecordBatchReader, String> {
    match input {
        FileInput::Remote(remote) => {
            let builder = handle
                .block_on(ParquetRecordBatchStreamBuilder::new(remote.clone()))
                .map_err(|error| {
                    format!(
                        "failed to read parquet metadata from {}: {error}",
                        remote.url
                    )
                })?;
            let projection = {
                let schema = builder.parquet_schema();
                ProjectionMask::columns(schema, ["Site", "movetext"])
            };
            builder
                .with_projection(projection)
                .build()
                .map(RecordBatchReader::Remote)
                .map_err(|error| format!("failed to build parquet reader: {error}"))
        }
        FileInput::Local(path) => {
            let file = File::open(path)
                .map_err(|error| format!("failed to open {}: {error}", path.display()))?;
            let builder = ParquetRecordBatchReaderBuilder::try_new(file).map_err(|error| {
                format!(
                    "failed to read parquet metadata from {}: {error}",
                    path.display()
                )
            })?;
            build_projected_reader(builder).map(RecordBatchReader::Local)
        }
    }
}

fn file_metadata(input: &FileInput, handle: &Handle) -> Result<(u64, u64), String> {
    match input {
        FileInput::Remote(remote) => {
            let mut remote = remote.clone();
            let size = remote.size;
            let metadata = handle
                .block_on(async {
                    ParquetMetaDataReader::new()
                        .load_and_finish(&mut remote, size)
                        .await
                })
                .map_err(|error| {
                    format!(
                        "failed to read parquet metadata from {}: {error}",
                        remote.url
                    )
                })?;
            Ok((
                metadata.file_metadata().num_rows() as u64,
                projected_column_bytes(&metadata),
            ))
        }
        FileInput::Local(path) => {
            let file = File::open(path)
                .map_err(|error| format!("failed to open {}: {error}", path.display()))?;
            let builder = ParquetRecordBatchReaderBuilder::try_new(file).map_err(|error| {
                format!(
                    "failed to read parquet metadata from {}: {error}",
                    path.display()
                )
            })?;
            let metadata = builder.metadata();
            Ok((
                metadata.file_metadata().num_rows() as u64,
                projected_column_bytes(metadata),
            ))
        }
    }
}

async fn fetch_hf_entries(
    client: &Client,
    year: &str,
    month: &str,
) -> Result<Vec<(String, u64)>, String> {
    let url =
        format!("{HF_BASE_URL}/api/datasets/{HF_DATASET}/tree/main/data/year={year}/month={month}");
    let mut last_error = String::new();
    for attempt in 0..3 {
        match client.get(&url).send().await {
            Ok(response) => match response.error_for_status() {
                Ok(response) => match response.json::<Value>().await {
                    Ok(value) => {
                        let entries = value.as_array().ok_or_else(|| {
                            format!("unexpected HuggingFace tree response for {url}")
                        })?;
                        let files = entries
                            .iter()
                            .filter_map(|entry| {
                                let path = entry.get("path")?.as_str()?;
                                if !path.ends_with(".parquet") {
                                    return None;
                                }
                                let size = entry.get("size")?.as_u64()?;
                                Some((path.to_string(), size))
                            })
                            .collect::<Vec<_>>();
                        return Ok(files);
                    }
                    Err(error) => last_error = error.to_string(),
                },
                Err(error) => last_error = error.to_string(),
            },
            Err(error) => last_error = error.to_string(),
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    Err(format!(
        "failed to list HuggingFace files for {year}-{month}: {last_error}"
    ))
}

async fn fetch_remote_size(client: &Client, url: &str) -> Result<u64, String> {
    let response = client
        .get(url)
        .header(RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(|error| format!("failed to inspect remote parquet file {url}: {error}"))?;
    let response = response
        .error_for_status()
        .map_err(|error| format!("failed to inspect remote parquet file {url}: {error}"))?;
    if let Some(total) = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit('/').next())
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Ok(total);
    }
    response
        .content_length()
        .ok_or_else(|| format!("could not determine size of remote parquet file {url}"))
}

impl WorkerSource {
    fn new(
        source: &Source,
        handle: &Handle,
        multi_progress: &MultiProgress,
    ) -> Result<Self, String> {
        let client = Client::builder()
            .user_agent(concat!("lichess_pgn_check/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| format!("failed to build HTTP client: {error}"))?;
        let handle = handle.clone();
        let needs_remote = !matches!(source, Source::File(path) if path.as_os_str() != "-");
        let download_bar = if needs_remote {
            Some(make_download_progress_bar(multi_progress))
        } else {
            None
        };

        let remote_file = |url: String, size: u64| RemoteFile {
            client: client.clone(),
            url,
            size,
            download_bar: download_bar
                .clone()
                .expect("remote source has download bar"),
        };

        let files: Vec<FileInput> = match source {
            Source::HuggingFace { year, month } => {
                let entries = handle.block_on(fetch_hf_entries(&client, year, month))?;
                if entries.is_empty() {
                    return Err(format!(
                        "no parquet files found for HuggingFace dataset {HF_DATASET} {year}-{month}"
                    ));
                }
                entries
                    .into_iter()
                    .map(|(path, size)| {
                        FileInput::Remote(remote_file(
                            format!("{HF_BASE_URL}/datasets/{HF_DATASET}/resolve/main/{path}"),
                            size,
                        ))
                    })
                    .collect()
            }
            Source::Url(url) => {
                let size = handle.block_on(fetch_remote_size(&client, url))?;
                vec![FileInput::Remote(remote_file(url.clone(), size))]
            }
            Source::File(path) => {
                if path.as_os_str() == "-" {
                    return Err("stdin is not supported for parquet input".to_string());
                }
                vec![FileInput::Local(path.clone())]
            }
        };

        let mut total_games = 0;
        let mut total_download_bytes = 0;
        for input in &files {
            let (rows, bytes) = file_metadata(input, &handle)?;
            total_games += rows;
            total_download_bytes += bytes;
        }
        if let Some(download_bar) = &download_bar {
            let already_downloaded = download_bar.position();
            let total_with_overhead =
                total_download_bytes.saturating_add(already_downloaded.saturating_mul(2));
            set_download_bar_total(download_bar, total_with_overhead);
        }

        Ok(Self {
            files,
            next_file_index: 0,
            current_reader: None,
            current_batch: None,
            current_row: 0,
            total_games,
            download_bar,
            handle,
        })
    }

    pub(crate) fn total_games(&self) -> u64 {
        self.total_games
    }

    pub(crate) fn next_game(&mut self) -> Result<Option<GameRow>, String> {
        loop {
            if let Some(batch) = self.current_batch.as_ref() {
                if self.current_row < batch.num_rows() {
                    let row = self.current_row;
                    self.current_row += 1;
                    let site_column = batch
                        .column_by_name("Site")
                        .ok_or_else(|| "parquet file has no Site column".to_string())?;
                    let movetext_column = batch
                        .column_by_name("movetext")
                        .ok_or_else(|| "parquet file has no movetext column".to_string())?;
                    let sites = site_column
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .ok_or_else(|| "Site column is not a string column".to_string())?;
                    let movetexts = movetext_column
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .ok_or_else(|| "movetext column is not a string column".to_string())?;
                    if sites.is_null(row) || movetexts.is_null(row) {
                        continue;
                    }
                    return Ok(Some(GameRow {
                        game_id: extract_lichess_game_id(sites.value(row)),
                        movetext: movetexts.value(row).to_string(),
                    }));
                }
                self.current_batch = None;
                self.current_row = 0;
            }

            if self.current_reader.is_none() {
                if self.next_file_index >= self.files.len() {
                    return Ok(None);
                }
                let input = &self.files[self.next_file_index];
                self.next_file_index += 1;
                self.current_reader = Some(open_reader(input, &self.handle)?);
            }

            match self
                .current_reader
                .as_mut()
                .expect("reader was just initialized")
                .next_batch(&self.handle)
            {
                Some(Ok(batch)) => {
                    self.current_batch = Some(batch);
                    self.current_row = 0;
                }
                Some(Err(error)) => {
                    return Err(format!("failed to read parquet batch: {error}"));
                }
                None => {
                    self.current_reader = None;
                }
            }
        }
    }
}

impl Drop for WorkerSource {
    fn drop(&mut self) {
        if let Some(download_bar) = self.download_bar.take() {
            download_bar.finish_and_clear();
        }
    }
}
