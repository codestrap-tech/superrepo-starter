use std::{
    fs::File,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, Once},
    time::{Duration, Instant},
};

use sqlx::{ConnectOptions, PgPool, postgres::PgConnectOptions};

pub const WRITER_PASSWORD: &str = "writer-test-password";
pub const READER_PASSWORD: &str = "reader-test-password";
pub const API_PASSWORD: &str = "api-test-password";
pub const LOGIN: &str = "tester@example.com";

const POSTGRES_INIT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/deploy/postgres-init.sql");
const INIT_PASSWORDS: [(&str, &str); 3] = [
    ("MALLARD_WRITER_PASSWORD", WRITER_PASSWORD),
    ("MALLARD_READER_PASSWORD", READER_PASSWORD),
    ("MALLARD_API_PASSWORD", API_PASSWORD),
];

type Shared<T> = tokio::sync::Mutex<Option<Arc<T>>>;
static READS: Shared<ReadFixture> = tokio::sync::Mutex::const_new(None);
static SAMPLE: Shared<Lake> = tokio::sync::Mutex::const_new(None);
static TEMPLATE: Shared<Postgres> = tokio::sync::Mutex::const_new(None);
static DROPS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn clean_up_at_exit() {
    extern "C" fn clean_up() {
        READS.try_lock().unwrap().take();
        SAMPLE.try_lock().unwrap().take();
        TEMPLATE.try_lock().unwrap().take();
        let mut success = true;
        for group in DROPS.lock().unwrap().chunks(8) {
            let children: Vec<_> = group
                .iter()
                .map(|(url, name)| {
                    let child = Command::new("dropdb")
                        .args([
                            "--no-password",
                            "--if-exists",
                            "--force",
                            "--maintenance-db",
                            url,
                            name,
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::piped())
                        .spawn();
                    (name, child)
                })
                .collect();
            for (name, child) in children {
                match child.and_then(Child::wait_with_output) {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => {
                        eprintln!("drop {name}: {}", String::from_utf8_lossy(&output.stderr));
                        success = false;
                    }
                    Err(err) => {
                        eprintln!("drop {name}: {err}");
                        success = false;
                    }
                }
            }
        }
        if !success {
            // SAFETY: all cleanup has finished. Do not run exit handlers a second time.
            unsafe { libc::_exit(1) }
        }
    }
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        // SAFETY: the callback has static lifetime and runs after libtest joins its tests.
        assert_eq!(unsafe { libc::atexit(clean_up) }, 0);
    });
}

pub struct Postgres {
    admin: PgConnectOptions,
    backend: Backend,
}

enum Backend {
    External {
        maintenance_url: String,
        database: String,
    },
    Docker {
        container: String,
    },
}

impl Postgres {
    pub async fn start() -> Self {
        let postgres = match std::env::var("MALLARD_TEST_DATABASE_URL") {
            Ok(maintenance_url) => Self::external(maintenance_url),
            Err(std::env::VarError::NotPresent) => Self::docker().await,
            Err(err) => panic!("MALLARD_TEST_DATABASE_URL: {err}"),
        };
        postgres.init();
        postgres
    }

    fn external(maintenance_url: String) -> Self {
        clean_up_at_exit();
        let database = format!("mallard_test_{}", uuid::Uuid::new_v4().simple());
        DROPS
            .lock()
            .unwrap()
            .push((maintenance_url.clone(), database.clone()));
        let admin = maintenance_url
            .parse::<PgConnectOptions>()
            .expect("parse MALLARD_TEST_DATABASE_URL")
            .database(&database);
        Self {
            admin,
            backend: Backend::External {
                maintenance_url,
                database,
            },
        }
    }

    async fn migrated(data: Option<&Path>, fresh_catalog: bool) -> (Self, PgPool) {
        let external = std::env::var("MALLARD_TEST_DATABASE_URL").ok();
        let Some(maintenance_url) = external.filter(|_| !fresh_catalog) else {
            let pg = Self::start().await;
            let db = pg.migrate().await;
            return (pg, db);
        };
        let template = {
            let mut slot = TEMPLATE.lock().await;
            if slot.is_none() {
                clean_up_at_exit();
                let pg = Self::start().await;
                pg.migrate().await.close().await;
                let data = tempfile::tempdir().unwrap();
                recycle_writer(attach_writer(&pg, data.path()));
                *slot = Some(Arc::new(pg));
            }
            slot.as_ref().unwrap().clone()
        };
        let pg = Self::external(maintenance_url.clone());
        let database = pg.admin.get_database().unwrap();
        let source = template.admin.get_database().unwrap();
        let create =
            format!("CREATE DATABASE {database} WITH TEMPLATE {source} OWNER analytics_owner");
        let grants = format!("REVOKE ALL ON DATABASE {database} FROM PUBLIC;
                                 GRANT CONNECT ON DATABASE {database} TO lake_writer, lake_reader, analytics_api");
        let output = Command::new("psql")
            .args([
                "-Xw",
                "--dbname",
                &maintenance_url,
                "-v",
                "ON_ERROR_STOP=1",
                "-c",
                &create,
                "-c",
                &grants,
            ])
            .output()
            .expect("clone the test database");
        assert!(
            output.status.success(),
            "clone fixture: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let db = pg.writer_pool().await;
        if let Some(data) = data {
            let changed = sqlx::query(
            "UPDATE ducklake.ducklake_metadata SET value = $1 WHERE key = 'data_path' AND scope IS NULL"
        ).bind(format!("{}/", data.canonicalize().unwrap().display()))
            .execute(&db).await.unwrap();
            assert_eq!(changed.rows_affected(), 1, "relocate the empty catalog");
        }
        (pg, db)
    }

    async fn writer_pool(&self) -> PgPool {
        PgPool::connect(&self.url("lake_writer", WRITER_PASSWORD))
            .await
            .unwrap()
    }

    async fn migrate(&self) -> PgPool {
        let db = self.writer_pool().await;
        mallard_server::store::migrate(&db).await.unwrap();
        db
    }

    pub async fn service_store() -> (Self, PgPool) {
        Self::migrated(None, false).await
    }

    async fn docker() -> Self {
        let output = Command::new("docker")
            .args(["run", "-d", "--rm", "-p", "127.0.0.1::5432"])
            .args([
                "-e",
                "POSTGRES_PASSWORD=postgres-test-password",
                "postgres:18",
            ])
            .output()
            .expect("run docker");
        assert!(
            output.status.success(),
            "docker run: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let container = String::from_utf8(output.stdout).unwrap().trim().to_owned();
        let mut port = Command::new("docker");
        port.args(["port", &container, "5432/tcp"]);
        let backend = Backend::Docker { container };
        let port = port.output().unwrap();
        assert!(
            port.status.success(),
            "docker port: {}",
            String::from_utf8_lossy(&port.stderr)
        );
        let port = String::from_utf8(port.stdout).unwrap();
        let port = port.trim().rsplit(':').next().unwrap().parse().unwrap();
        let admin = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(port)
            .username("postgres")
            .password("postgres-test-password")
            .database("postgres");

        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok(db) = PgPool::connect_with(admin.clone()).await {
                db.close().await;
                break;
            }
            assert!(Instant::now() < deadline, "Postgres did not start");
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Self {
            admin: admin.database("lake"),
            backend,
        }
    }

    fn init(&self) {
        let mut psql = match &self.backend {
            Backend::External {
                maintenance_url,
                database,
            } => {
                let mut cmd = Command::new("psql");
                cmd.args(["--dbname", maintenance_url])
                    .args(["--set", &format!("lake_database={database}")]);
                cmd
            }
            Backend::Docker { container } => {
                let mut cmd = Command::new("docker");
                cmd.args(["exec", "-i"]);
                for (name, _) in INIT_PASSWORDS {
                    cmd.args(["--env", name]);
                }
                cmd.args([container, "psql", "-U", "postgres", "-d", "postgres"]);
                cmd
            }
        };
        let output = psql
            .arg("-Xw")
            .envs(INIT_PASSWORDS)
            .stdin(File::open(POSTGRES_INIT).expect("open postgres-init.sql"))
            .output()
            .expect("run psql");
        assert!(
            output.status.success(),
            "initialize test database: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub fn url(&self, user: &str, password: &str) -> String {
        self.admin
            .clone()
            .username(user)
            .password(password)
            .to_url_lossy()
            .into()
    }

    pub fn catalog(&self, user: &str) -> String {
        let host = self
            .admin
            .get_socket()
            .and_then(|p| p.to_str())
            .unwrap_or_else(|| self.admin.get_host().trim_matches(['[', ']']));
        let mut catalog = format!(
            "ducklake:postgres:host={host} port={} dbname={} user={user}",
            self.admin.get_port(),
            self.admin.get_database().unwrap()
        );
        for (key, value) in self.admin.to_url_lossy().query_pairs() {
            if matches!(&*key, "hostaddr" | "sslmode") {
                catalog.push_str(&format!(" {key}={value}"));
            }
        }
        catalog
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let (name, result) = match &*self {
            Self::Docker { container } => (
                container,
                Command::new("docker")
                    .args(["rm", "-f", container])
                    .output(),
            ),
            Self::External { .. } => return,
        };
        let error = match result {
            Ok(output) if output.status.success() => return,
            Ok(output) => String::from_utf8_lossy(&output.stderr).into_owned(),
            Err(err) => err.to_string(),
        };
        if std::thread::panicking() {
            eprintln!("clean up Postgres fixture {name}: {error}");
        } else {
            panic!("clean up Postgres fixture {name}: {error}");
        }
    }
}

pub struct Lake {
    writer: Mutex<Option<duckdb::Connection>>,
    pub db: PgPool,
    pub postgres: Postgres,
    dir: tempfile::TempDir,
    shared: bool,
}

impl Lake {
    pub async fn create() -> Self {
        let lake = Self::empty().await;
        lake.writer()
            .execute_batch(
                "BEGIN;
                 CREATE TABLE lake.main.sample_calls (id VARCHAR, model VARCHAR, source_uri VARCHAR);
                 INSERT INTO lake.main.sample_calls VALUES
                   ('a1', 'm1', 'one.jsonl'), ('a2', 'm1', 'one.jsonl'), ('b1', 'm2', 'two.jsonl');
                 COMMIT;",
            )
            .unwrap();
        lake
    }

    pub async fn empty() -> Self {
        Self::private(false).await
    }

    async fn private(fresh_catalog: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("lake");
        std::fs::create_dir(&data).unwrap();
        install_extensions();
        let (postgres, db) = Postgres::migrated(Some(&data), fresh_catalog).await;
        Self {
            writer: Mutex::new(None),
            db,
            postgres,
            dir,
            shared: false,
        }
    }

    pub fn data_path(&self) -> PathBuf {
        self.dir.path().join("lake")
    }

    pub async fn shared() -> Arc<Self> {
        let mut slot = SAMPLE.lock().await;
        if slot.is_none() {
            clean_up_at_exit();
            let mut lake = Self::create().await;
            lake.shared = true;
            let writer = lake.writer.lock().unwrap().take().unwrap();
            recycle_writer(writer);
            lake.db.close().await;
            *slot = Some(Arc::new(lake));
        }
        slot.as_ref().unwrap().clone()
    }

    pub fn writer(&self) -> duckdb::Connection {
        self.writer
            .lock()
            .unwrap()
            .get_or_insert_with(|| attach_writer(&self.postgres, &self.data_path()))
            .try_clone()
            .unwrap()
    }

    pub fn files(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                }
                out.push(path);
            }
        }
        let mut files = Vec::new();
        walk(&self.data_path(), &mut files);
        files.sort();
        files
    }

    pub fn set_read_only(&self, read_only: bool) {
        let mode = if read_only { "a-w" } else { "u+w" };
        let status = Command::new("chmod")
            .args(["-R", mode])
            .arg(self.data_path())
            .status()
            .unwrap();
        assert!(status.success());
    }
}

static WRITERS: Mutex<Vec<duckdb::Connection>> = Mutex::new(Vec::new());

fn fixture_connection() -> duckdb::Connection {
    let config = duckdb::Config::default().with("threads", "1").unwrap();
    duckdb::Connection::open_in_memory_with_flags(config).unwrap()
}

fn attach_writer(pg: &Postgres, data: &Path) -> duckdb::Connection {
    let idle = WRITERS.lock().unwrap().pop();
    let conn = idle.unwrap_or_else(|| {
        let conn = fixture_connection();
        conn.execute_batch("LOAD ducklake; LOAD postgres;").unwrap();
        conn
    });
    conn.execute_batch(&format!(
        "ATTACH '{catalog} password={WRITER_PASSWORD}' AS lake
         (DATA_PATH '{data}/', METADATA_SCHEMA 'ducklake');",
        catalog = pg.catalog("lake_writer"),
        data = data.canonicalize().unwrap().display(),
    ))
    .unwrap();
    conn
}

fn recycle_writer(conn: duckdb::Connection) {
    if conn.execute_batch("DETACH lake").is_ok() {
        WRITERS.lock().unwrap().push(conn);
    }
}

impl Drop for Lake {
    fn drop(&mut self) {
        if let Some(conn) = self.writer.get_mut().unwrap().take() {
            recycle_writer(conn);
        }
        self.set_read_only(false);
    }
}

pub struct ReadFixture {
    pub query: QueryProcess,
    pub lake: Arc<Lake>,
}

impl ReadFixture {
    pub async fn get() -> Self {
        let mut slot = READS.lock().await;
        if slot.is_none() {
            let lake = Lake::shared().await;
            let query = QueryProcess::start_listening(
                &lake,
                &lake.postgres,
                &[("MALLARD_READ_MAX_BYTES", "250000")],
                None,
            )
            .await;
            *slot = Some(Arc::new(Self { query, lake }));
        }
        let shared = slot.as_ref().unwrap();
        Self {
            query: QueryProcess {
                client: reqwest::Client::new(),
                ..shared.query.clone()
            },
            lake: shared.lake.clone(),
        }
    }
}

#[derive(Clone)]
pub struct QueryProcess {
    child: Arc<QueryChild>,
    pub metrics: String,
    pub http: String,
    pub cloudflare: Option<String>,
    pub client: reqwest::Client,
}

impl QueryProcess {
    pub async fn start(lake: &Lake) -> Self {
        Self::start_with(lake, &[]).await
    }

    pub async fn start_with(lake: &Lake, env: &[(&str, &str)]) -> Self {
        assert!(
            !lake.shared,
            "Start a server on the shared sample with QueryProcess::with_private_store"
        );
        Self::start_listening(lake, &lake.postgres, env, None).await
    }

    pub async fn with_private_store(
        store: &Postgres,
        env: &[(&str, &str)],
        issuers: Option<&str>,
    ) -> Self {
        let sample = Lake::shared().await;
        Self::start_listening(&sample, store, env, issuers).await
    }

    async fn start_listening(
        lake: &Lake,
        store: &Postgres,
        env: &[(&str, &str)],
        issuers: Option<&str>,
    ) -> Self {
        let mut exits = Vec::new();
        for _ in 0..3 {
            match Self::try_start(lake, store, env, issuers).await {
                Ok(process) => return process,
                Err(status) => exits.push(status),
            }
        }
        panic!("the query process exited during startup: {exits:?}");
    }

    async fn try_start(
        lake: &Lake,
        store: &Postgres,
        env: &[(&str, &str)],
        issuers: Option<&str>,
    ) -> Result<Self, std::process::ExitStatus> {
        lake.set_read_only(true);
        let http_port = free_port();
        let metrics = format!("127.0.0.1:{}", free_port());
        let cloudflare = issuers.map(|_| format!("127.0.0.1:{}", free_port()));
        let mut command = Command::new(env!("CARGO_BIN_EXE_mallard-server"));
        command.env_clear();
        if let (Some(addr), Some(issuers)) = (&cloudflare, issuers) {
            command
                .env("MALLARD_CLOUDFLARE_ADDR", addr)
                .env("MALLARD_TOKEN_ISSUERS", issuers);
        }
        let child = command
            .arg("query")
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", std::env::var("HOME").unwrap_or_default())
            .envs(std::env::var_os("TMPDIR").map(|dir| ("TMPDIR", dir)))
            .env("TZ", "UTC")
            .env("TOKIO_WORKER_THREADS", "2")
            .env("MALLARD_DUCKDB_THREADS", "2")
            .env("RUST_LOG", "warn")
            .env(
                "MALLARD_DATABASE_URL",
                store.url("analytics_api", API_PASSWORD),
            )
            .env("MALLARD_CATALOG", lake.postgres.catalog("lake_reader"))
            .env("PGPASSWORD", READER_PASSWORD)
            .env("MALLARD_DATA_PATH", lake.data_path())
            .env("MALLARD_HTTP_ADDR", format!("127.0.0.1:{http_port}"))
            .env("MALLARD_METRICS_ADDR", &metrics)
            .envs(env.iter().copied())
            .spawn()
            .expect("start the query process");
        let process = Self {
            child: Arc::new(QueryChild(Mutex::new(child))),
            http: format!("http://127.0.0.1:{http_port}"),
            cloudflare: cloudflare.map(|addr| format!("http://{addr}")),
            metrics: format!("http://{metrics}/metrics"),
            client: reqwest::Client::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = process.child.0.lock().unwrap().try_wait().unwrap() {
                return Err(status);
            }
            if process.healthy().await {
                return Ok(process);
            }
            assert!(Instant::now() < deadline, "the query process did not start");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn healthy(&self) -> bool {
        let url = format!("{}/healthz", self.http);
        match self.client.get(url).send().await {
            Ok(response) if response.status().is_success() => {
                response.text().await.is_ok_and(|body| body == "ok")
            }
            _ => false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.child.0.lock().unwrap().try_wait().unwrap().is_none()
    }

    pub fn cpu_time(&self) -> Duration {
        let pid = self.child.0.lock().unwrap().id();
        let out = Command::new("ps")
            .args(["-o", "time=", "-p", &pid.to_string()])
            .output()
            .expect("run ps");
        let text = String::from_utf8(out.stdout).unwrap();
        let (days, clock) = text.trim().split_once('-').unwrap_or(("0", text.trim()));
        let seconds = clock.split(':').fold(0.0, |total, part| {
            total * 60.0 + part.parse::<f64>().unwrap()
        });
        Duration::from_secs_f64(days.parse::<f64>().unwrap() * 86_400.0 + seconds)
    }

    pub async fn terminate(&self, grace: Duration) -> bool {
        let pid = self.child.0.lock().unwrap().id();
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) }, 0);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !self.is_running() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    pub async fn sql(&self, body: serde_json::Value) -> reqwest::Response {
        self.client
            .post(format!("{}/sql", self.http))
            .header("Tailscale-User-Login", LOGIN)
            .json(&body)
            .send()
            .await
            .unwrap()
    }
}

struct QueryChild(Mutex<Child>);

impl Drop for QueryChild {
    fn drop(&mut self) {
        let child = self.0.get_mut().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub struct LoaderProcess {
    child: Child,
    pub metrics: String,
}

impl LoaderProcess {
    pub fn start(lake: &Lake, source: &Path) -> Self {
        Self::start_with(lake, source, &[])
    }

    pub fn start_with(lake: &Lake, source: &Path, env: &[(&str, &str)]) -> Self {
        let metrics = format!("127.0.0.1:{}", free_port());
        let child = loader_command(lake, &metrics, source)
            .envs(env.iter().copied())
            .spawn()
            .expect("start the loader");
        Self {
            child,
            metrics: format!("http://{metrics}/metrics"),
        }
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for LoaderProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

pub fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

pub fn install_extensions() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let conn = fixture_connection();
        for name in mallard_server::extensions::EXTERNAL_EXTENSIONS.lines() {
            conn.execute_batch(&format!("INSTALL {name}")).unwrap();
        }
    });
}

pub async fn scrape(url: &str) -> String {
    reqwest::get(url).await.unwrap().text().await.unwrap()
}

fn loader_command(lake: &Lake, metrics: &str, source: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mallard-server"));
    command
        .arg("load")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", std::env::var("HOME").unwrap_or_default())
        .envs(std::env::var_os("TMPDIR").map(|dir| ("TMPDIR", dir)))
        .env("TZ", "UTC")
        .env("MALLARD_DUCKDB_THREADS", "1")
        .env("TOKIO_WORKER_THREADS", "2")
        .env("RUST_LOG", "warn")
        .env(
            "MALLARD_DATABASE_URL",
            lake.postgres.url("lake_writer", WRITER_PASSWORD),
        )
        .env("MALLARD_CATALOG", lake.postgres.catalog("lake_writer"))
        .env("PGPASSWORD", WRITER_PASSWORD)
        .env("MALLARD_DATA_PATH", lake.data_path())
        .env("MALLARD_METRICS_ADDR", metrics)
        .env("MALLARD_LOCAL_SAMPLE_BUCKET", "sample")
        .env("MALLARD_LOCAL_SAMPLE_PATH", source);
    command
}
