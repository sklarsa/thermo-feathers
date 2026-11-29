//! The gateway's messages against a real QuestDB: SPEC.md's tables, created as SPEC.md says, take
//! what `encode` writes without new columns or rejections, and a message re-sent after a reconnect
//! (as the sender does with anything unacked) leaves no duplicates in the deduplicated tables.
//! Needs Docker. `scripts/questdb-test.sh` runs it.

use std::net::TcpStream;
use std::time::{Duration, Instant};

use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::SyncRunner;
use testcontainers::{Container, GenericImage, ImageExt};
use thermo_feathers::qwp::{self, Encoder};
use thermo_feathers::{GatewayStatus, Rec, Sample, Status, encode, proto};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// The version the gateway is run against; QWP ingress needs 10.x.
const IMAGE: (&str, &str) = ("questdb/questdb", "10.2.0");
const TABLES: [&str; 4] = [
    "room_readings",
    "device_status",
    "gateway_status",
    "device_locations",
];
/// 2027-01-15, in µs.
const T0: i64 = 1_800_000_000_000_000;

struct Db {
    _c: Container<GenericImage>,
    http: String,
    ws: String,
}

impl Db {
    fn start() -> Self {
        let c = GenericImage::new(IMAGE.0, IMAGE.1)
            .with_exposed_port(9000.tcp())
            .with_wait_for(WaitFor::message_on_stdout("server-main enjoy"))
            .with_startup_timeout(Duration::from_secs(120))
            .start()
            .expect("QuestDB container (is Docker running?)");
        let host = c.get_host().unwrap();
        let port = c.get_host_port_ipv4(9000).unwrap();
        Db {
            _c: c,
            http: format!("http://{host}:{port}"),
            ws: format!("ws://{host}:{port}/write/v4"),
        }
    }

    /// Runs `sql` with /exec; panics on an error.
    fn exec(&self, sql: &str) {
        let body = ureq::get(format!("{}/exec", self.http))
            .query("query", sql)
            .call()
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
            .body_mut()
            .read_to_string()
            .unwrap();
        assert!(!body.contains("\"error\""), "{sql}: {body}");
    }

    /// `sql`'s rows as CSV lines (/exp), header dropped.
    fn rows(&self, sql: &str) -> Vec<String> {
        let body = ureq::get(format!("{}/exp", self.http))
            .query("query", sql)
            .call()
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
            .body_mut()
            .read_to_string()
            .unwrap();
        body.lines().skip(1).map(|l| l.replace('"', "")).collect()
    }

    /// Every table's columns, as `table,column,type`.
    fn columns(&self) -> Vec<String> {
        TABLES
            .iter()
            .flat_map(|t| {
                self.rows(&format!(
                    "SELECT \"column\", type FROM table_columns('{t}')"
                ))
                .into_iter()
                .map(move |r| format!("{t},{r}"))
            })
            .collect()
    }

    /// Waits until every WAL table has applied what it was sent, and none is suspended.
    fn wait_applied(&self) {
        let t0 = Instant::now();
        loop {
            let rows =
                self.rows("SELECT name, suspended, writerTxn, sequencerTxn FROM wal_tables()");
            for r in &rows {
                let f: Vec<&str> = r.split(',').collect();
                assert_eq!(f[1], "false", "WAL suspended: {r}");
            }
            if rows.iter().all(|r| {
                let f: Vec<&str> = r.split(',').collect();
                f[2] == f[3]
            }) {
                return;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "WAL not applied: {rows:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// A QWP connection, upgraded as qwp-embedded's sender does it.
    fn connect(&self) -> WebSocket<MaybeTlsStream<TcpStream>> {
        let mut req = self.ws.as_str().into_client_request().unwrap();
        let h = req.headers_mut();
        h.insert("X-QWP-Max-Version", "1".parse().unwrap());
        h.insert("X-QWP-Client-Id", "thermo-questdb-test".parse().unwrap());
        let (ws, resp) = tungstenite::connect(req).expect("QWP upgrade");
        assert_eq!(resp.headers()["x-qwp-version"], "1");
        ws
    }
}

/// The SQL in SPEC.md's first ```sql block: the tables it tells you to create.
fn spec_ddl() -> Vec<String> {
    let spec = include_str!("../../SPEC.md");
    let block = spec
        .split("```sql\n")
        .nth(1)
        .expect("a ```sql block in SPEC.md");
    let block = &block[..block.find("```").unwrap()];
    let sql: String = block
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    sql.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Sends one message on `ws`, as the sender would: a fresh connection's symbol dictionary first.
/// Returns QuestDB's status for it.
fn send(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, symbols: &[&str], recs: &[Rec]) -> u8 {
    let mut buf = vec![0u8; 16 * 1024];
    let mut e = Encoder::with_symbols(&mut buf, 0, symbols).unwrap();
    encode(&mut e, recs).unwrap();
    let n = e.finish();
    ws.send(Message::Binary(buf[..n].to_vec().into())).unwrap();
    loop {
        match ws.read().unwrap() {
            Message::Binary(b) => {
                let (status, _, msg) = qwp::parse_response(&b).expect("a QWP response");
                if status != qwp::STATUS_OK {
                    eprintln!("QuestDB status {status}: {}", String::from_utf8_lossy(msg));
                }
                return status;
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            m => panic!("unexpected {m:?}"),
        }
    }
}

fn recs() -> Vec<Rec> {
    let s = |i: u32, t: f32, rh: f32| Sample::new((T0 / 1_000_000) as u32 + i, t, rh, 0);
    vec![
        Rec::Reading {
            dev: 0,
            s: s(0, 21.25, 40.5),
        },
        Rec::Reading {
            dev: 0,
            s: s(60, 21.5, 41.0),
        },
        Rec::Reading {
            dev: 2,
            s: s(0, -5.75, 88.0),
        },
        Rec::Status {
            dev: 0,
            fw: 1,
            s: Status {
                t_us: T0,
                battery_v: 3.9,
                battery_pct: 87.5,
                rssi_dbm: -61,
                channel: 6,
                rtc_drift_ppm: -12,
                boot_count: 7,
                link: proto::Link {
                    sends: 5,
                    send_fails: 1,
                    no_replies: 2,
                    sweeps: 3,
                    sweep_misses: 4,
                },
                ..Default::default()
            },
        },
        Rec::Location {
            dev: 2,
            room: 3,
            t_us: T0,
        },
        Rec::Gateway {
            fw: 1,
            s: GatewayStatus {
                t_us: T0,
                uptime_s: 3600,
                channel: 6,
                qwp_acks: 9,
                frames: 12,
                ..Default::default()
            },
        },
    ]
}

const SYMBOLS: [&str; 4] = ["a1b2c3", "0.4.0-abcdef", "d4e5f6", "Kid's room"];

#[test]
fn questdb_takes_what_the_gateway_sends() {
    let db = Db::start();
    for sql in spec_ddl() {
        db.exec(&sql);
    }
    let columns = db.columns();
    assert_eq!(
        columns
            .iter()
            .filter(|c| c.starts_with("room_readings,"))
            .count(),
        5
    );

    let mut ws = db.connect();
    assert_eq!(send(&mut ws, &SYMBOLS, &recs()), qwp::STATUS_OK);
    db.wait_applied();
    // every column encode writes is one SPEC.md made, of the same type: QWP adds a column for
    // any name the table doesn't have
    assert_eq!(
        db.columns(),
        columns,
        "encode wrote columns SPEC.md's tables don't have"
    );

    assert_eq!(
        db.rows("SELECT device, temp_c, rh_pct, flags, ts FROM room_readings ORDER BY device, ts"),
        [
            "a1b2c3,21.25,40.5,0,2027-01-15T08:00:00.000000Z",
            "a1b2c3,21.5,41.0,0,2027-01-15T08:01:00.000000Z",
            "d4e5f6,-5.75,88.0,0,2027-01-15T08:00:00.000000Z",
        ]
    );
    assert_eq!(
        db.rows(
            "SELECT device, fw_version, battery_v, battery_pct, rssi_dbm, channel, rtc_drift_ppm, \
             boot_count, sends, send_fails, no_replies, sweeps, sweep_misses FROM device_status"
        ),
        ["a1b2c3,0.4.0-abcdef,3.9,87.5,-61,6,-12,7,5,1,2,3,4"]
    );
    assert_eq!(
        db.rows("SELECT fw_version, uptime_s, channel, qwp_acks, frames, ts FROM gateway_status"),
        ["0.4.0-abcdef,3600,6,9,12,2027-01-15T08:00:00.000000Z"]
    );
    assert_eq!(
        db.rows("SELECT device, room FROM device_locations"),
        ["d4e5f6,Kid's room"]
    );

    // A reconnect re-sends everything unacked, from a fresh symbol dictionary. Deduplication
    // absorbs it.
    drop(ws);
    let mut ws = db.connect();
    assert_eq!(send(&mut ws, &SYMBOLS, &recs()), qwp::STATUS_OK);
    db.wait_applied();
    let count = |t: &str| db.rows(&format!("SELECT count() FROM {t}"))[0].clone();
    assert_eq!(count("room_readings"), "3");
    assert_eq!(count("device_status"), "1");
    assert_eq!(count("gateway_status"), "1");
    assert_eq!(count("device_locations"), "1");
}
