use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::Value;

use stryx::{
    builder::TableBuilder,
    config::{
        Compression as StryxCompression, DuplicatePolicy, FilterType, KeyOrder, TableOptions,
    },
    reader::TableReader,
};

/// A command-line utility for creating, querying, and managing Stryx tables.
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Create a Stryx table from an input file.
    Create(CreateArgs),

    /// Display table metadata and configuration.
    Inspect(InspectArgs),

    /// Retrieve the value associated with a specific key.
    Get(GetArgs),

    /// Scan table records with optional prefix filtering and result limits.
    Scan(ScanArgs),

    /// Verify the integrity of a Stryx table.
    Verify(VerifyArgs),

    /// Display table statistics.
    Stats(StatsArgs),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum InputFormat {
    /// Delimiter-separated key-value records.
    #[default]
    Delimited,

    /// Comma-separated values.
    Csv,

    /// JSON-formatted key-value records.
    Json,

    /// Newline-delimited JSON records.
    Jsonl,
}

#[derive(Args, Debug)]
pub struct CreateArgs {
    /// Path to the input file containing key-value records.
    pub input: PathBuf,

    /// Path to the generated Stryx table.
    #[arg(short, long)]
    pub output: PathBuf,

    /// Format of the input file.
    #[arg(long, value_enum, default_value_t = InputFormat::Delimited)]
    pub format: InputFormat,

    /// Field separator for delimited input.
    #[arg(long, value_parser = parse_delimiter)]
    pub delimiter: Option<char>,

    /// Treat the first row of the input as a header.
    #[arg(long)]
    pub headers: bool,

    /// Compression algorithm used to store table data.
    #[arg(long, value_enum, default_value_t = Compression::None)]
    pub compression: Compression,

    /// Probabilistic filter used to accelerate key lookups.
    #[arg(long, value_enum, default_value_t = Filter::BinaryFuse16)]
    pub filter: Filter,

    /// Allow duplicate keys
    #[arg(long)]
    pub allow_duplicates: bool,

    /// Automatically sort input records lexicographically before writing.
    #[arg(long)]
    pub sort: bool,
}

#[derive(Args, Debug)]
pub struct InspectArgs {
    /// Path to the Stryx table to inspect.
    pub table: PathBuf,
}

#[derive(Args, Debug)]
pub struct GetArgs {
    /// Path to the Stryx table to query.
    pub table: PathBuf,

    /// Key to look up in the table.
    #[arg(long)]
    pub key: String,
}

#[derive(Args, Debug)]
pub struct ScanArgs {
    /// Path to the Stryx table to scan.
    pub table: PathBuf,

    /// Only return records whose keys begin with this prefix.
    #[arg(long)]
    pub prefix: Option<String>,

    /// Maximum number of records to return.
    #[arg(long)]
    pub limit: Option<usize>,
}

#[derive(Args, Debug)]
pub struct VerifyArgs {
    /// Path to the Stryx table to verify.
    pub table: PathBuf,
}

#[derive(Args, Debug)]
pub struct StatsArgs {
    /// Path to the Stryx table to analyze.
    pub table: PathBuf,
}

#[derive(Args, Debug)]
pub struct BenchArgs {
    /// Path to the Stryx table to benchmark.
    pub table: PathBuf,

    /// Table operation to benchmark.
    #[arg(long, value_enum)]
    pub operation: BenchOperation,

    /// Number of worker threads to use during the benchmark.
    #[arg(long, default_value_t = 1)]
    pub threads: usize,

    /// Number of benchmark iterations to perform.
    #[arg(long, default_value_t = 10_000)]
    pub iterations: usize,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    /// Store table data without compression.
    None,

    /// LZ4 compression, optimized for speed.
    Lz4,

    /// Zstandard compression, balancing speed and compression ratio.
    Zstd,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Disable probabilistic key filtering.
    None,

    /// 8-bit Binary Fuse filter with lower memory overhead.
    BinaryFuse8,

    /// 16-bit Binary Fuse filter balancing size and false-positive rate.
    BinaryFuse16,

    /// 32-bit Binary Fuse filter with a very low false-positive rate.
    BinaryFuse32,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchOperation {
    /// Benchmark point lookups by key.
    Get,

    /// Benchmark sequential table scans.
    Scan,
}

#[derive(Deserialize)]
struct JsonRecord {
    key: String,
    value: Value,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Command::Create(args) => create(args),
        Command::Inspect(args) => inspect(args),
        Command::Get(args) => get(args),
        Command::Scan(args) => scan(args),
        Command::Verify(args) => verify(args),
        Command::Stats(args) => stats(args),
    }
}

fn create(args: CreateArgs) -> Result<()> {
    validate_create_args(&args)?;

    let options = TableOptions {
        compression: match args.compression {
            Compression::None => StryxCompression::None,
            Compression::Lz4 => StryxCompression::Lz4,
            Compression::Zstd => StryxCompression::Zstd(3),
        },
        filter_type: match args.filter {
            Filter::None => FilterType::None,
            Filter::BinaryFuse8 => FilterType::BinaryFuse8,
            Filter::BinaryFuse16 => FilterType::BinaryFuse16,
            Filter::BinaryFuse32 => FilterType::BinaryFuse32,
        },
        duplicate_policy: if args.allow_duplicates {
            DuplicatePolicy::Allow
        } else {
            DuplicatePolicy::Reject
        },
        key_order: if args.sort {
            KeyOrder::Lexicographic
        } else {
            KeyOrder::Presorted
        },
        ..TableOptions::default()
    };

    let input = BufReader::new(
        File::open(&args.input)
            .with_context(|| format!("Failed to open input file '{}'", args.input.display()))?,
    );

    let mut table = TableBuilder::create(&args.output, options)
        .with_context(|| format!("Failed to create table '{}'", args.output.display()))?;

    let mut add = |key: &[u8], value: &[u8]| -> Result<()> {
        table.add(key, value)?;
        Ok(())
    };

    match args.format {
        InputFormat::Delimited => {
            ingest_delimited(input, args.delimiter.unwrap_or('\t'), &mut add)?;
        }

        InputFormat::Csv => {
            ingest_csv(input, args.headers, &mut add)?;
        }

        InputFormat::Json => {
            ingest_json(input, &mut add)?;
        }

        InputFormat::Jsonl => {
            ingest_jsonl(input, &mut add)?;
        }
    }

    let (metadata, statistics) = table.finalize().context("Failed to finalize SSTable")?;

    println!("Table created successfully.");
    println!("Output: {}", args.output.display());
    println!("\n{metadata}");
    println!("\n{statistics}");

    Ok(())
}

fn validate_create_args(args: &CreateArgs) -> Result<()> {
    ensure!(
        args.delimiter.is_none() || args.format == InputFormat::Delimited,
        "--delimiter is only supported with --format delimited"
    );

    ensure!(
        !args.headers || args.format == InputFormat::Csv,
        "--headers is only supported with --format csv"
    );

    ensure!(
        args.input != args.output,
        "Input and output paths must be different"
    );

    if args.output.exists() {
        ensure!(
            args.input.canonicalize()? != args.output.canonicalize()?,
            "Input and output refer to the same path"
        );
    }

    Ok(())
}

fn parse_delimiter(value: &str) -> Result<char, String> {
    match value {
        "\\t" => Ok('\t'),
        "\\s" => Ok(' '),

        _ => {
            let mut chars = value.chars();

            match (chars.next(), chars.next()) {
                (Some('\n' | '\r' | '\0'), _) => Err("Invalid delimiter".into()),

                (Some(delimiter), None) => Ok(delimiter),

                _ => Err("Expected a single character, \\t, or \\s".into()),
            }
        }
    }
}

fn ingest_delimited<R, F>(input: R, delimiter: char, add: &mut F) -> Result<()>
where
    R: BufRead,
    F: FnMut(&[u8], &[u8]) -> Result<()>,
{
    let mut input = input;
    let mut line = String::new();
    let mut line_number = 0usize;

    loop {
        line.clear();

        if input.read_line(&mut line)? == 0 {
            break;
        }

        line_number += 1;

        let record = line.trim_end_matches(['\r', '\n']);

        if record.is_empty() {
            continue;
        }

        let (key, value) = record.split_once(delimiter).with_context(|| {
            format!(
                "Invalid input at line {line_number}: \
                     expected key{delimiter:?}value"
            )
        })?;

        ensure!(!key.is_empty(), "Empty key at line {line_number}");

        add(key.as_bytes(), value.as_bytes())
            .with_context(|| format!("Failed to insert record at line {line_number}"))?;
    }

    Ok(())
}

fn ingest_csv<R, F>(input: R, headers: bool, add: &mut F) -> Result<()>
where
    R: io::Read,
    F: FnMut(&[u8], &[u8]) -> Result<()>,
{
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(headers)
        .flexible(false)
        .from_reader(input);

    if headers {
        let header = reader.byte_headers()?;

        ensure!(
            header.len() == 2,
            "Expected exactly two CSV columns: key and value"
        );
    }

    let mut record = csv::ByteRecord::new();

    while reader.read_byte_record(&mut record)? {
        let line_number = record
            .position()
            .map(|position| position.line())
            .unwrap_or(0);

        ensure!(
            record.len() == 2,
            "Invalid CSV record at line {line_number}: \
             expected exactly two fields, found {}",
            record.len()
        );

        let key = &record[0];
        let value = &record[1];

        ensure!(!key.is_empty(), "Empty key at CSV line {line_number}");

        add(key, value)
            .with_context(|| format!("Failed to insert CSV record at line {line_number}"))?;
    }

    Ok(())
}

fn ingest_json<R, F>(input: R, add: &mut F) -> Result<()>
where
    R: io::Read,
    F: FnMut(&[u8], &[u8]) -> Result<()>,
{
    let records: BTreeMap<String, Value> =
        serde_json::from_reader(input).context("Expected a JSON object mapping keys to values")?;

    let mut buffer = Vec::new();

    for (key, value) in records {
        ensure!(!key.is_empty(), "Empty key in JSON input");

        buffer.clear();

        serde_json::to_writer(&mut buffer, &value)
            .with_context(|| format!("Failed to serialize value for key '{key}'"))?;

        add(key.as_bytes(), &buffer)
            .with_context(|| format!("Failed to insert JSON record '{key}'"))?;
    }

    Ok(())
}

fn ingest_jsonl<R, F>(input: R, add: &mut F) -> Result<()>
where
    R: BufRead,
    F: FnMut(&[u8], &[u8]) -> Result<()>,
{
    let mut input = input;
    let mut line = String::new();
    let mut buffer = Vec::new();
    let mut line_number = 0usize;

    loop {
        line.clear();

        if input.read_line(&mut line)? == 0 {
            break;
        }

        line_number += 1;

        if line.trim().is_empty() {
            continue;
        }

        let record: JsonRecord = serde_json::from_str(&line)
            .with_context(|| format!("Invalid JSONL record at line {line_number}"))?;

        ensure!(
            !record.key.is_empty(),
            "Empty key at JSONL line {line_number}"
        );

        buffer.clear();

        serde_json::to_writer(&mut buffer, &record.value)
            .with_context(|| format!("Failed to serialize JSONL value at line {line_number}"))?;

        add(record.key.as_bytes(), &buffer)
            .with_context(|| format!("Failed to insert JSONL record at line {line_number}"))?;
    }

    Ok(())
}

fn inspect(args: InspectArgs) -> Result<()> {
    let reader = TableReader::open(&args.table)
        .with_context(|| format!("Failed to open table '{}'", args.table.display()))?;

    println!("{}", reader.metadata());

    Ok(())
}

fn get(args: GetArgs) -> Result<()> {
    let mut reader = TableReader::open(&args.table)?;

    match reader.get(args.key.as_bytes())? {
        Some(value) => {
            println!("{}", String::from_utf8_lossy(&value));
        }

        None => {
            println!("Key not found.");
        }
    }

    Ok(())
}

fn scan(args: ScanArgs) -> Result<()> {
    let mut reader = TableReader::open(&args.table)?;

    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());

    let limit = args.limit.unwrap_or(usize::MAX);

    if let Some(prefix) = args.prefix {
        for record in reader.prefix(prefix.as_bytes())?.take(limit) {
            let record = record?;

            writeln!(
                output,
                "{}\t{}",
                String::from_utf8_lossy(&record.key),
                String::from_utf8_lossy(&record.value)
            )?;
        }
    } else {
        for record in reader.iter().take(limit) {
            let record = record?;

            writeln!(
                output,
                "{}\t{}",
                String::from_utf8_lossy(&record.key),
                String::from_utf8_lossy(&record.value)
            )?;
        }
    }

    output.flush()?;

    Ok(())
}

fn verify(args: VerifyArgs) -> Result<()> {
    let mut reader = TableReader::open(&args.table)?;
    let expected = reader.metadata().record_count;

    let mut verified = 0u64;

    for record in reader.iter() {
        record.with_context(|| format!("Verification failed after {verified} records"))?;

        verified += 1;
    }

    if verified != expected {
        bail!(
            "Record count mismatch: expected {expected}, \
             verified {verified}"
        );
    }

    println!("Verification successful.");
    println!("Records verified: {verified}");
    println!("\n{}", reader.stats());

    Ok(())
}

fn stats(args: StatsArgs) -> Result<()> {
    let mut reader = TableReader::open(&args.table)?;

    println!("{}", reader.metadata());

    for _record in reader.iter() {}

    println!("\n{}", reader.stats());

    Ok(())
}
