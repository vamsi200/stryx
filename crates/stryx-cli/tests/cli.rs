use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const RECORD_COUNT: usize = 100_000;
static TEST_ID: AtomicUsize = AtomicUsize::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        loop {
            let id = TEST_ID.fetch_add(1, Ordering::Relaxed);

            let path =
                std::env::temp_dir().join(format!("stryx-cli-test-{}-{id}", std::process::id()));

            match fs::create_dir(&path) {
                Ok(()) => return Self(path),

                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    continue;
                }

                Err(err) => {
                    panic!("Failed to create test directory: {err}");
                }
            }
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.file(name);

        fs::write(&path, data).unwrap();

        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn execute(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stryx"))
        .args(args)
        .output()
        .expect("Failed to execute stryx")
}

fn run(args: &[&str]) -> Output {
    let output = execute(args);

    assert!(
        output.status.success(),
        "Command failed: {args:?}\n\
         Exit status: {}\n\
         stdout:\n{}\n\
         stderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );

    output
}

fn run_fail(args: &[&str]) -> Output {
    let output = execute(args);

    assert!(
        !output.status.success(),
        "Expected command to fail: {args:?}\n\
         stdout:\n{}\n\
         stderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );

    output
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("Invalid UTF-8 in stdout")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("Invalid UTF-8 in path")
}

fn create(input: &Path, output: &Path, extra: &[&str]) -> Output {
    let mut args = vec!["create", path_str(input), "-o", path_str(output)];

    args.extend_from_slice(extra);

    run(&args)
}

fn create_fail(input: &Path, output: &Path, extra: &[&str]) -> Output {
    let mut args = vec!["create", path_str(input), "-o", path_str(output)];

    args.extend_from_slice(extra);

    run_fail(&args)
}

fn get(table: &Path, key: &str) -> String {
    let result = run(&["get", path_str(table), "--key", key]);

    let value = stdout(&result);

    value.strip_suffix('\n').unwrap_or(&value).to_owned()
}

fn scan(table: &Path, extra: &[&str]) -> String {
    let mut args = vec!["scan", path_str(table)];

    args.extend_from_slice(extra);

    stdout(&run(&args))
}

fn inspect(table: &Path) -> String {
    stdout(&run(&["inspect", path_str(table)]))
}

fn verify(table: &Path, expected: usize) {
    let result = run(&["verify", path_str(table)]);
    let output = stdout(&result);

    assert!(output.contains("Verification successful."));

    assert!(
        output
            .lines()
            .any(|line| { line == format!("Records verified: {expected}") }),
        "Unexpected verification output:\n{output}"
    );
}

fn assert_value(table: &Path, key: &str, expected: &str) {
    assert_eq!(get(table, key), expected, "Incorrect value for key {key:?}");
}

fn assert_record_count(table: &Path, expected: usize) {
    let output = inspect(table);

    let count = output
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim() == "Record count")
        .map(|(_, value)| value.trim().parse::<usize>().unwrap());

    assert_eq!(count, Some(expected), "Unexpected metadata:\n{output}");
}

#[derive(Clone, Copy)]
enum FixtureFormat {
    Delimited(char),
    Csv,
    Json,
    Jsonl,
}

impl FixtureFormat {
    fn filename(self) -> &'static str {
        match self {
            Self::Delimited(_) => "records.txt",
            Self::Csv => "records.csv",
            Self::Json => "records.json",
            Self::Jsonl => "records.jsonl",
        }
    }
}

fn record_key(index: usize) -> String {
    format!("user:{index:08}")
}

fn record_value(index: usize) -> String {
    format!("username_{index:08}_test_data")
}

fn fixture(format: FixtureFormat) -> (TestDir, PathBuf, PathBuf) {
    let dir = TestDir::new();
    let input = dir.file(format.filename());
    let output = dir.file("records.stryx");

    let mut writer = BufWriter::new(File::create(&input).unwrap());

    if matches!(format, FixtureFormat::Json) {
        writeln!(writer, "{{").unwrap();
    }

    for i in 0..RECORD_COUNT {
        let key = record_key(i);
        let value = record_value(i);

        match format {
            FixtureFormat::Delimited(delimiter) => {
                writeln!(writer, "{key}{delimiter}{value}").unwrap();
            }

            FixtureFormat::Csv => {
                writeln!(writer, "{key},{value}").unwrap();
            }

            FixtureFormat::Json => {
                let suffix = if i + 1 == RECORD_COUNT { "" } else { "," };

                writeln!(writer, "\"{key}\":\"{value}\"{suffix}").unwrap();
            }

            FixtureFormat::Jsonl => {
                writeln!(writer, "{{\"key\":\"{key}\",\"value\":\"{value}\"}}").unwrap();
            }
        }
    }

    if matches!(format, FixtureFormat::Json) {
        writeln!(writer, "}}").unwrap();
    }

    writer.flush().unwrap();

    (dir, input, output)
}

fn tsv_fixture() -> (TestDir, PathBuf, PathBuf) {
    fixture(FixtureFormat::Delimited('\t'))
}

fn assert_sample_records(table: &Path, json_encoded: bool) {
    for i in [0, 1, 100, 1_000, RECORD_COUNT / 2, RECORD_COUNT - 1] {
        let key = record_key(i);
        let value = record_value(i);

        let expected = if json_encoded {
            format!("\"{value}\"")
        } else {
            value
        };

        assert_value(table, &key, &expected);
    }
}

#[test]
fn create_100k_records() {
    let (_dir, input, output) = tsv_fixture();

    let result = create(&input, &output, &[]);

    assert!(stdout(&result).contains("Table created successfully."));
    assert!(output.is_file());
    assert!(fs::metadata(&output).unwrap().len() > 0);

    assert_record_count(&output, RECORD_COUNT);
}

#[test]
fn inspect_table() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let metadata = inspect(&output);

    assert_record_count(&output, RECORD_COUNT);

    for field in [
        "Block count",
        "File size",
        "Min key",
        "Max key",
        "Index offset",
        "Index size",
        "Compression",
    ] {
        assert!(metadata.contains(field), "Missing metadata field: {field}");
    }

    assert!(metadata.contains(&record_key(0)));
    assert!(metadata.contains(&record_key(RECORD_COUNT - 1)));
}

#[test]
fn retrieve_records() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    assert_sample_records(&output, false);
}

#[test]
fn missing_key() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    assert_eq!(get(&output, "user:99999999"), "Key not found.");
}

#[test]
fn full_scan() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = scan(&output, &[]);

    let mut count = 0;

    for (index, line) in result.lines().enumerate() {
        let expected = format!("{}\t{}", record_key(index), record_value(index));

        assert_eq!(line, expected);

        count += 1;
    }

    assert_eq!(count, RECORD_COUNT);
}

#[test]
fn prefix_scan() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = scan(&output, &["--prefix", "user:00000"]);

    let records: Vec<_> = result.lines().collect();

    assert_eq!(records.len(), 1_000);

    for (index, record) in records.iter().enumerate() {
        assert_eq!(
            *record,
            format!("{}\t{}", record_key(index), record_value(index))
        );
    }
}

#[test]
fn prefix_scan_no_matches() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = scan(&output, &["--prefix", "nonexistent:"]);

    assert!(result.is_empty());
}

#[test]
fn limited_scan() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = scan(&output, &["--limit", "10"]);

    let records: Vec<_> = result.lines().collect();

    assert_eq!(records.len(), 10);

    for (index, record) in records.iter().enumerate() {
        assert_eq!(
            *record,
            format!("{}\t{}", record_key(index), record_value(index))
        );
    }
}

#[test]
fn zero_limit_scan() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    assert!(scan(&output, &["--limit", "0"]).is_empty());
}

#[test]
fn prefix_scan_with_limit() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = scan(&output, &["--prefix", "user:00050", "--limit", "25"]);

    let records: Vec<_> = result.lines().collect();

    assert_eq!(records.len(), 25);

    for (index, record) in records.iter().enumerate() {
        let i = 50_000 + index;

        assert_eq!(*record, format!("{}\t{}", record_key(i), record_value(i)));
    }
}

#[test]
fn prefix_scan_with_zero_limit() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = scan(&output, &["--prefix", "user:", "--limit", "0"]);

    assert!(result.is_empty());
}

#[test]
fn verify_100k_records() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    verify(&output, RECORD_COUNT);
}

#[test]
fn table_stats() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let result = run(&["stats", path_str(&output)]);
    let output = stdout(&result);

    assert!(output.contains("Record count"));
    assert!(output.contains(&RECORD_COUNT.to_string()));
    assert!(output.contains("Block count"));
}

#[test]
fn space_delimited_100k_records() {
    let (_dir, input, output) = fixture(FixtureFormat::Delimited(' '));

    create(&input, &output, &["--delimiter", " "]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, false);
    verify(&output, RECORD_COUNT);
}

#[test]
fn custom_delimiter_100k_records() {
    let (_dir, input, output) = fixture(FixtureFormat::Delimited('='));

    create(&input, &output, &["--delimiter", "="]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, false);
    verify(&output, RECORD_COUNT);
}

#[test]
fn escaped_delimiters() {
    for (delimiter, argument) in [('\t', "\\t"), (' ', "\\s")] {
        let dir = TestDir::new();

        let input = dir.write(
            "records.txt",
            format!("key1{delimiter}value1\nkey2{delimiter}value2\n"),
        );

        let output = dir.file("records.stryx");

        create(&input, &output, &["--delimiter", argument]);

        assert_value(&output, "key1", "value1");
        assert_value(&output, "key2", "value2");

        verify(&output, 2);
    }
}

#[test]
fn unicode_delimiter() {
    let dir = TestDir::new();

    let input = dir.write("records.txt", "key1→value1\nkey2→value2\n");

    let output = dir.file("records.stryx");

    create(&input, &output, &["--delimiter", "→"]);

    assert_value(&output, "key1", "value1");
    assert_value(&output, "key2", "value2");

    verify(&output, 2);
}

#[test]
fn delimiter_inside_value() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.txt",
        "key1=value=with=delimiters\n\
         key2=another=value\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--delimiter", "="]);

    assert_value(&output, "key1", "value=with=delimiters");
    assert_value(&output, "key2", "another=value");

    verify(&output, 2);
}

#[test]
fn space_inside_value() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.txt",
        "key1 John Doe lives in India\n\
         key2 Alice Smith lives in Germany\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--delimiter", " "]);

    assert_value(&output, "key1", "John Doe lives in India");

    assert_value(&output, "key2", "Alice Smith lives in Germany");

    verify(&output, 2);
}

#[test]
fn preserve_value_whitespace() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "key1\t  value with whitespace  \n");

    let output = dir.file("records.stryx");

    create(&input, &output, &[]);

    assert_value(&output, "key1", "  value with whitespace  ");
}

#[test]
fn delimited_crlf_input() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "key1\tvalue1\r\nkey2\tvalue2\r\n");

    let output = dir.file("records.stryx");

    create(&input, &output, &[]);

    assert_value(&output, "key1", "value1");
    assert_value(&output, "key2", "value2");

    verify(&output, 2);
}

#[test]
fn delimited_without_final_newline() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "key1\tvalue1\nkey2\tvalue2");

    let output = dir.file("records.stryx");

    create(&input, &output, &[]);

    assert_value(&output, "key2", "value2");

    verify(&output, 2);
}

#[test]
fn delimited_blank_lines() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "\nkey1\tvalue1\n\nkey2\tvalue2\n\n");

    let output = dir.file("records.stryx");

    create(&input, &output, &[]);

    verify(&output, 2);
}

#[test]
fn csv_100k_records() {
    let (_dir, input, output) = fixture(FixtureFormat::Csv);

    create(&input, &output, &["--format", "csv"]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, false);
    verify(&output, RECORD_COUNT);
}

#[test]
fn csv_with_headers() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.csv",
        "key,value\n\
         key1,value1\n\
         key2,value2\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "csv", "--headers"]);

    assert_record_count(&output, 2);

    assert_value(&output, "key1", "value1");
    assert_value(&output, "key2", "value2");

    assert_eq!(get(&output, "key"), "Key not found.");

    verify(&output, 2);
}

#[test]
fn csv_without_headers() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.csv",
        "key,value\n\
         key1,value1\n\
         key2,value2\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "csv"]);

    assert_record_count(&output, 3);

    assert_value(&output, "key", "value");
    assert_value(&output, "key1", "value1");
    assert_value(&output, "key2", "value2");

    verify(&output, 3);
}

#[test]
fn csv_quoted_fields() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.csv",
        "key1,\"John Doe, India\"\n\
         key2,\"Alice Smith, Germany\"\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "csv"]);

    assert_value(&output, "key1", "John Doe, India");
    assert_value(&output, "key2", "Alice Smith, Germany");

    verify(&output, 2);
}

#[test]
fn csv_quoted_key() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.csv",
        "\"key,1\",value1\n\
         \"key,2\",value2\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "csv"]);

    assert_value(&output, "key,1", "value1");
    assert_value(&output, "key,2", "value2");

    verify(&output, 2);
}

#[test]
fn csv_escaped_quotes() {
    let dir = TestDir::new();

    let input = dir.write("records.csv", "key1,\"He said \"\"hello\"\"\"\n");

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "csv"]);

    assert_value(&output, "key1", "He said \"hello\"");

    verify(&output, 1);
}

#[test]
fn csv_multiline_value() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.csv",
        "key1,\"first line\nsecond line\nthird line\"\n\
         key2,value2\n",
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "csv"]);

    assert_value(&output, "key1", "first line\nsecond line\nthird line");

    assert_value(&output, "key2", "value2");

    verify(&output, 2);
}

#[test]
fn json_100k_records() {
    let (_dir, input, output) = fixture(FixtureFormat::Json);

    create(&input, &output, &["--format", "json"]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, true);
    verify(&output, RECORD_COUNT);
}

#[test]
fn json_unsorted_keys() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.json",
        r#"{
            "key3": "value3",
            "key1": "value1",
            "key2": "value2"
        }"#,
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "json"]);

    assert_value(&output, "key1", "\"value1\"");
    assert_value(&output, "key2", "\"value2\"");
    assert_value(&output, "key3", "\"value3\"");

    let result = scan(&output, &[]);

    assert_eq!(
        result,
        "key1\t\"value1\"\n\
         key2\t\"value2\"\n\
         key3\t\"value3\"\n"
    );

    verify(&output, 3);
}

#[test]
fn json_value_types() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.json",
        r#"{
            "array": [1, 2, 3],
            "boolean": true,
            "float": 3.14,
            "integer": 42,
            "null": null,
            "object": {"name": "John"},
            "string": "hello world"
        }"#,
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "json"]);

    for (key, expected) in [
        ("array", "[1,2,3]"),
        ("boolean", "true"),
        ("float", "3.14"),
        ("integer", "42"),
        ("null", "null"),
        ("object", r#"{"name":"John"}"#),
        ("string", "\"hello world\""),
    ] {
        assert_value(&output, key, expected);
    }

    verify(&output, 7);
}

#[test]
fn json_nested_objects() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.json",
        r#"{
            "user:001": {
                "profile": {
                    "name": "John"
                }
            }
        }"#,
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "json"]);

    assert_value(&output, "user:001", r#"{"profile":{"name":"John"}}"#);

    verify(&output, 1);
}

#[test]
fn json_unicode_values() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.json",
        r#"{
            "key1": "こんにちは",
            "key2": "తెలుగు",
            "key3": "नमस्ते"
        }"#,
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "json"]);

    assert_value(&output, "key1", "\"こんにちは\"");
    assert_value(&output, "key2", "\"తెలుగు\"");
    assert_value(&output, "key3", "\"नमस्ते\"");

    verify(&output, 3);
}

#[test]
fn jsonl_100k_records() {
    let (_dir, input, output) = fixture(FixtureFormat::Jsonl);

    create(&input, &output, &["--format", "jsonl"]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, true);
    verify(&output, RECORD_COUNT);
}

#[test]
fn jsonl_value_types() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.jsonl",
        concat!(
            r#"{"key":"array","value":[1,2,3]}"#,
            "\n",
            r#"{"key":"boolean","value":false}"#,
            "\n",
            r#"{"key":"integer","value":42}"#,
            "\n",
            r#"{"key":"null","value":null}"#,
            "\n",
            r#"{"key":"object","value":{"name":"John"}}"#,
            "\n",
            r#"{"key":"string","value":"hello"}"#,
            "\n",
        ),
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "jsonl"]);

    for (key, expected) in [
        ("array", "[1,2,3]"),
        ("boolean", "false"),
        ("integer", "42"),
        ("null", "null"),
        ("object", r#"{"name":"John"}"#),
        ("string", "\"hello\""),
    ] {
        assert_value(&output, key, expected);
    }

    verify(&output, 6);
}

#[test]
fn jsonl_blank_lines() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.jsonl",
        concat!(
            "\n",
            r#"{"key":"key1","value":"value1"}"#,
            "\n",
            "   \n",
            "\n",
            r#"{"key":"key2","value":"value2"}"#,
            "\n",
        ),
    );

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "jsonl"]);

    assert_value(&output, "key1", "\"value1\"");
    assert_value(&output, "key2", "\"value2\"");

    verify(&output, 2);
}

#[test]
fn jsonl_escaped_newlines() {
    let dir = TestDir::new();

    let input = dir.write("records.jsonl", r#"{"key":"key1","value":"first\nsecond"}"#);

    let output = dir.file("records.stryx");

    create(&input, &output, &["--format", "jsonl"]);

    assert_value(&output, "key1", r#""first\nsecond""#);

    verify(&output, 1);
}

fn test_compression(compression: &str) {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &["--compression", compression]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, false);
    verify(&output, RECORD_COUNT);
}

#[test]
fn compression_none() {
    test_compression("none");
}

#[test]
fn compression_lz4() {
    test_compression("lz4");
}

#[test]
fn compression_zstd() {
    test_compression("zstd");
}

fn test_filter(filter: &str) {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &["--filter", filter]);

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, false);

    for i in RECORD_COUNT..RECORD_COUNT + 100 {
        assert_eq!(get(&output, &record_key(i)), "Key not found.");
    }

    verify(&output, RECORD_COUNT);
}

#[test]
fn filter_none() {
    test_filter("none");
}

#[test]
fn filter_binary_fuse8() {
    test_filter("binary-fuse8");
}

#[test]
fn filter_binary_fuse16() {
    test_filter("binary-fuse16");
}

#[test]
fn filter_binary_fuse32() {
    test_filter("binary-fuse32");
}

#[test]
fn jsonl_zstd_binary_fuse16() {
    let (_dir, input, output) = fixture(FixtureFormat::Jsonl);

    create(
        &input,
        &output,
        &[
            "--format",
            "jsonl",
            "--compression",
            "zstd",
            "--filter",
            "binary-fuse16",
        ],
    );

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, true);
    verify(&output, RECORD_COUNT);
}

#[test]
fn csv_lz4_binary_fuse8() {
    let (_dir, input, output) = fixture(FixtureFormat::Csv);

    create(
        &input,
        &output,
        &[
            "--format",
            "csv",
            "--compression",
            "lz4",
            "--filter",
            "binary-fuse8",
        ],
    );

    assert_record_count(&output, RECORD_COUNT);
    assert_sample_records(&output, false);
    verify(&output, RECORD_COUNT);
}

#[test]
fn invalid_delimited_record() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.tsv",
        "key1\tvalue1\n\
         invalid_record\n",
    );

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &[]);

    assert!(stderr(&result).contains("line 2"));
}

#[test]
fn delimited_empty_key() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "\tvalue\n");

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &[]);

    assert!(stderr(&result).contains("Empty key"));
}

#[test]
fn csv_invalid_column_count() {
    for data in ["key1\n", "key1,value1,extra\n", "key1,value1\nkey2\n"] {
        let dir = TestDir::new();

        let input = dir.write("records.csv", data);
        let output = dir.file("records.stryx");

        create_fail(&input, &output, &["--format", "csv"]);
    }
}

#[test]
fn csv_invalid_header() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.csv",
        "key,value,extra\n\
         key1,value1,extra\n",
    );

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &["--format", "csv", "--headers"]);

    assert!(stderr(&result).contains("two CSV columns"));
}

#[test]
fn csv_empty_key() {
    let dir = TestDir::new();

    let input = dir.write("records.csv", ",value\n");

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &["--format", "csv"]);

    assert!(stderr(&result).contains("Empty key"));
}

#[test]
fn malformed_json() {
    let dir = TestDir::new();

    let input = dir.write("records.json", r#"{"key1":"value1","key2":}"#);

    let output = dir.file("records.stryx");

    create_fail(&input, &output, &["--format", "json"]);
}

#[test]
fn json_invalid_root_type() {
    for data in ["[1,2,3]", "\"string\"", "42", "null"] {
        let dir = TestDir::new();

        let input = dir.write("records.json", data);
        let output = dir.file("records.stryx");

        create_fail(&input, &output, &["--format", "json"]);
    }
}

#[test]
fn json_empty_key() {
    let dir = TestDir::new();

    let input = dir.write("records.json", r#"{"":"value"}"#);

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &["--format", "json"]);

    assert!(stderr(&result).contains("Empty key"));
}

#[test]
fn malformed_jsonl() {
    let dir = TestDir::new();

    let input = dir.write(
        "records.jsonl",
        concat!(
            r#"{"key":"key1","value":"value1"}"#,
            "\n",
            r#"{"key":"key2","value":}"#,
            "\n",
        ),
    );

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &["--format", "jsonl"]);

    assert!(stderr(&result).contains("line 2"));
}

#[test]
fn jsonl_missing_fields() {
    for data in [r#"{"key":"key1"}"#, r#"{"value":"value1"}"#, r#"{}"#] {
        let dir = TestDir::new();

        let input = dir.write("records.jsonl", data);
        let output = dir.file("records.stryx");

        create_fail(&input, &output, &["--format", "jsonl"]);
    }
}

#[test]
fn jsonl_invalid_key_type() {
    let dir = TestDir::new();

    let input = dir.write("records.jsonl", r#"{"key":123,"value":"value"}"#);

    let output = dir.file("records.stryx");

    create_fail(&input, &output, &["--format", "jsonl"]);
}

#[test]
fn jsonl_empty_key() {
    let dir = TestDir::new();

    let input = dir.write("records.jsonl", r#"{"key":"","value":"value"}"#);

    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &["--format", "jsonl"]);

    assert!(stderr(&result).contains("Empty key"));
}

#[test]
fn invalid_delimiter() {
    let dir = TestDir::new();

    let input = dir.write("records.txt", "key1=value1\n");

    let output = dir.file("records.stryx");

    for delimiter in ["", "abc", "\\n", "\n", "\r"] {
        create_fail(&input, &output, &["--delimiter", delimiter]);
    }
}

#[test]
fn delimiter_with_incompatible_format() {
    let dir = TestDir::new();

    let input = dir.write("records.txt", "key1,value1\n");

    let output = dir.file("records.stryx");

    for format in ["csv", "json", "jsonl"] {
        let result = create_fail(&input, &output, &["--format", format, "--delimiter", "="]);

        assert!(stderr(&result).contains("--delimiter is only supported"));
    }
}

#[test]
fn headers_with_incompatible_format() {
    let dir = TestDir::new();

    let input = dir.write("records.txt", "key1\tvalue1\n");

    let output = dir.file("records.stryx");

    for format in ["delimited", "json", "jsonl"] {
        let result = create_fail(&input, &output, &["--format", format, "--headers"]);

        assert!(stderr(&result).contains("--headers is only supported"));
    }
}

#[test]
fn invalid_format() {
    let dir = TestDir::new();

    let input = dir.write("records.txt", "key1\tvalue1\n");

    let output = dir.file("records.stryx");

    create_fail(&input, &output, &["--format", "invalid"]);
}

#[test]
fn invalid_compression() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "key1\tvalue1\n");

    let output = dir.file("records.stryx");

    create_fail(&input, &output, &["--compression", "invalid"]);
}

#[test]
fn invalid_filter() {
    let dir = TestDir::new();

    let input = dir.write("records.tsv", "key1\tvalue1\n");

    let output = dir.file("records.stryx");

    create_fail(&input, &output, &["--filter", "invalid"]);
}

#[test]
fn missing_input_file() {
    let dir = TestDir::new();

    let input = dir.file("nonexistent.tsv");
    let output = dir.file("records.stryx");

    let result = create_fail(&input, &output, &[]);

    assert!(stderr(&result).contains("Failed to open input file"));
}

#[test]
fn missing_table_file() {
    let dir = TestDir::new();

    let table = dir.file("nonexistent.stryx");

    run_fail(&["inspect", path_str(&table)]);
    run_fail(&["verify", path_str(&table)]);
    run_fail(&["scan", path_str(&table)]);
    run_fail(&["stats", path_str(&table)]);

    run_fail(&["get", path_str(&table), "--key", "key1"]);
}

#[test]
fn input_and_output_same_file() {
    let dir = TestDir::new();

    let original = "key1\tvalue1\n";

    let input = dir.write("records.tsv", original);

    create_fail(&input, &input, &[]);

    assert_eq!(fs::read_to_string(&input).unwrap(), original);
}

#[test]
fn invalid_table_file() {
    let dir = TestDir::new();

    let table = dir.write("invalid.stryx", b"This is not a valid SSTable");

    run_fail(&["inspect", path_str(&table)]);
    run_fail(&["verify", path_str(&table)]);
    run_fail(&["scan", path_str(&table)]);
}

#[test]
fn truncated_table_file() {
    let (_dir, input, output) = tsv_fixture();

    create(&input, &output, &[]);

    let file = fs::OpenOptions::new().write(true).open(&output).unwrap();

    let length = file.metadata().unwrap().len();

    file.set_len(length / 2).unwrap();

    drop(file);

    run_fail(&["verify", path_str(&output)]);
}

#[test]
fn cli_help() {
    let result = run(&["--help"]);
    let output = stdout(&result);

    for command in ["create", "inspect", "get", "scan", "verify", "stats"] {
        assert!(output.contains(command));
    }
}

#[test]
fn create_help() {
    let result = run(&["create", "--help"]);
    let output = stdout(&result);

    for argument in [
        "--format",
        "--delimiter",
        "--headers",
        "--compression",
        "--filter",
        "--output",
    ] {
        assert!(output.contains(argument));
    }
}

#[test]
fn cli_version() {
    let result = run(&["--version"]);

    assert!(stdout(&result).contains("stryx"));
}
