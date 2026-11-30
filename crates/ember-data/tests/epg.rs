//! Live TV guide: parsing captured provider answers, storage and now/next, the background
//! pass against a mock provider, and the now/next benchmark (ignored; run on the Pi).

use ember_data::clients::http_client;
use ember_data::clients::xtream::Xtream;
use ember_data::config::{Config, XtreamConfig};
use ember_data::epg::{self, EpgRow};
use ember_data::store::write::LiveChannelRow;
use ember_data::store::{now, Store};
use ember_data::sync::{Change, SyncHandle, SyncOptions};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use wiremock::matchers::{path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Inside both captured guides: 2026-11-29 15:10 UTC (18:10 in Istanbul).
const T0: i64 = 1_795_965_000;

fn fixture(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

/// A captured answer with every timestamp moved by `delta` seconds.
fn shifted(name: &str, delta: i64) -> Value {
    let mut v = fixture(name);
    for l in v["epg_listings"].as_array_mut().unwrap() {
        for k in ["start_timestamp", "stop_timestamp"] {
            let t: i64 = l[k].as_str().unwrap().parse().unwrap();
            l[k] = json!((t + delta).to_string());
        }
    }
    v
}

fn ch(sid: i64, name: &str, epg: &str) -> LiveChannelRow {
    LiveChannelRow {
        stream_id: sid,
        name: name.into(),
        num: sid,
        icon: String::new(),
        group_id: "1".into(),
        epg_id: epg.into(),
    }
}

fn channels() -> Vec<LiveChannelRow> {
    vec![
        ch(101, "TR| TRT 1 HD", "TRT1.tr"),
        ch(102, "TR| TRT 1 4K", ""), // shares TRT 1 HD's guide
        ch(103, "TR| ATV HD", "ATV.tr"),
        ch(104, "TR| BEIN SPORTS 1", ""), // no guide at the provider
        ch(105, "TR| SHOW TV HD", "ShowTV.tr"),
        ch(106, "TR| SHOW TV 4K", "ShowTVx.tr"),
        ch(107, "TR| SHOW TV FHD", ""), // two candidate ids: no guide rather than a guess
    ]
}

fn store_with_guide(at: i64) -> Store {
    let mut s = Store::open_in_memory().unwrap();
    s.replace_live(&[("1".into(), "Türkiye".into())], &channels())
        .unwrap();
    let trt = epg::parse_listings(&shifted("xtream_short_epg_trt1.json", at - T0), 0, i64::MAX);
    let atv = epg::parse_listings(&shifted("xtream_short_epg_atv.json", at - T0), 0, i64::MAX);
    s.replace_epg(
        &[("TRT1.tr".into(), trt), ("ATV.tr".into(), atv)],
        &["TRT1.tr".into(), "ATV.tr".into(), "ShowTV.tr".into()],
        at,
    )
    .unwrap();
    s
}

#[test]
fn captured_answers_parse() {
    let trt = epg::parse_listings(&fixture("xtream_short_epg_trt1.json"), 0, i64::MAX);
    assert_eq!(trt.len(), 16);
    assert_eq!(trt[0].title, "Kod Adı Kırlangıç");
    assert_eq!(
        trt[0].description,
        "Gizli bir görevde iz süren ekibin hikâyesi."
    );
    assert_eq!(trt[1].title, "Ana Haber");
    // Provider strings are UTC; the box shows Istanbul time (+03:00, no DST).
    assert_eq!(epg::clock(trt[1].start, 3 * 3600), "19:00");
    assert_eq!(epg::clock(trt[1].stop, 3 * 3600), "20:00");
    let atv = epg::parse_listings(&fixture("xtream_short_epg_atv.json"), 0, i64::MAX);
    let (n, x) = epg::now_next(&atv, T0);
    assert_eq!(n.unwrap().title, "Güneşin Doğduğu Yer"); // not the "Dizi" placeholder
    assert_eq!(x.unwrap().title, "ATV Ana Haber");
}

#[test]
fn now_next_for_a_channel_list() {
    let s = store_with_guide(T0);
    let ids = [104, 101, 102, 103, 105, 106, 107, 999];
    let nn = s.epg_now_next(&ids, T0).unwrap();
    assert_eq!(
        nn.iter().map(|n| n.stream_id).collect::<Vec<_>>(),
        ids.to_vec()
    );
    let title = |i: usize| {
        (
            nn[i].now.as_ref().map(|p| p.title.as_str()),
            nn[i].next.as_ref().map(|p| p.title.as_str()),
        )
    };
    assert_eq!(title(0), (None, None));
    assert_eq!(title(1), (Some("Kod Adı Kırlangıç"), Some("Ana Haber")));
    assert_eq!(title(2), title(1), "4K twin shares the HD guide");
    assert_eq!(
        title(3),
        (Some("Güneşin Doğduğu Yer"), Some("ATV Ana Haber"))
    );
    assert_eq!(title(4), (None, None)); // id known, no rows stored
    assert_eq!(title(6), (None, None)); // ambiguous sibling
    assert_eq!(title(7), (None, None)); // unknown stream
    let now = nn[1].now.as_ref().unwrap();
    assert_eq!(now.progress(T0), (T0 - now.start) as f32 / 5400.0);
    assert_eq!(epg::valid_until(&nn), Some(T0 + 50 * 60)); // 16:00 UTC, both change
                                                           // Later in the evening the overlapping "Program" placeholder is skipped.
    let late = T0 + 6 * 3600 + 20 * 60; // 21:30 UTC
    let nn = s.epg_now_next(&[101], late).unwrap();
    assert_eq!(nn[0].now.as_ref().unwrap().title, "3'te 3");
    assert_eq!(nn[0].next.as_ref().unwrap().title, "Dizi");
    // A channel's schedule.
    let sched = s.epg_schedule(102, T0, T0 + 3 * 3600).unwrap();
    let titles: Vec<_> = sched.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(titles, ["Kod Adı Kırlangıç", "Ana Haber", "Teşkilat"]);
}

#[test]
fn replace_prunes_and_keeps() {
    let mut s = store_with_guide(T0);
    let count = |s: &Store, ch: &str| {
        s.epg_schedule(
            match ch {
                "TRT1.tr" => 101,
                _ => 103,
            },
            0,
            i64::MAX,
        )
        .unwrap()
        .len()
    };
    assert_eq!(count(&s, "TRT1.tr"), 13); // 16 captured, 3 start past now + 24 h
                                          // Six hours later, ATV failed to answer (not in `fetched`) and TRT 1 left the list:
                                          // ATV keeps its rows minus the ones that ended over 2 h ago, TRT 1's are dropped.
    let later = T0 + 6 * 3600;
    let atv_before = count(&s, "ATV.tr");
    s.replace_epg(&[], &["ATV.tr".into()], later).unwrap();
    assert_eq!(
        s.epg_synced().unwrap(),
        Some(T0),
        "nothing fetched: not fresh"
    );
    assert_eq!(count(&s, "TRT1.tr"), 0);
    let atv_after = count(&s, "ATV.tr");
    assert!(
        atv_after < atv_before && atv_after > 0,
        "{atv_before} → {atv_after}"
    );
    let rows = s.epg_schedule(103, 0, i64::MAX).unwrap();
    assert!(rows.iter().all(|p| p.stop > later - epg::KEEP_PAST));
    // A fresh answer replaces the old rows of that id.
    let one = vec![EpgRow {
        start: later,
        stop: later + 600,
        title: "Yeni".into(),
        description: String::new(),
    }];
    s.replace_epg(&[("ATV.tr".into(), one)], &["ATV.tr".into()], later)
        .unwrap();
    assert_eq!(count(&s, "ATV.tr"), 1);
    assert_eq!(s.epg_synced().unwrap(), Some(later));
    // Junk rows stored by an older build (before the 12 h filter) go on the next pass.
    let junk = vec![EpgRow {
        start: later - 3600,
        stop: later + 24 * 3600,
        title: "Adsız Kahraman".into(),
        description: String::new(),
    }];
    s.replace_epg(&[("ATV.tr".into(), junk)], &["ATV.tr".into()], later)
        .unwrap();
    assert_eq!(count(&s, "ATV.tr"), 0);
}

#[test]
fn sources_are_one_stream_per_guide_id() {
    let s = store_with_guide(T0);
    let src = s.epg_sources().unwrap();
    assert_eq!(
        src,
        vec![
            ("TRT1.tr".to_string(), 101),
            ("ATV.tr".to_string(), 103),
            ("ShowTV.tr".to_string(), 105),
            ("ShowTVx.tr".to_string(), 106),
        ]
    );
}

async fn mock_guides(server: &MockServer, delta: i64) {
    for (sid, file) in [
        ("101", "xtream_short_epg_trt1.json"),
        ("103", "xtream_short_epg_atv.json"),
    ] {
        Mock::given(path("/player_api.php"))
            .and(query_param("action", "get_short_epg"))
            .and(query_param("stream_id", sid))
            .respond_with(ResponseTemplate::new(200).set_body_json(shifted(file, delta)))
            .mount(server)
            .await;
    }
    // A stream whose guide id the provider doesn't know: an empty list.
    Mock::given(path("/player_api.php"))
        .and(query_param("action", "get_short_epg"))
        .and(query_param("stream_id", "105"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"epg_listings": []})))
        .mount(server)
        .await;
}

fn xtream(server: &MockServer) -> Xtream {
    let mut x = Xtream::new(
        http_client(),
        &XtreamConfig {
            base_url: server.uri(),
            username: "u".into(),
            password: "p".into(),
            ..Default::default()
        },
    )
    .unwrap();
    x.retry_backoff = Duration::from_millis(5);
    x
}

#[tokio::test]
async fn guide_pass_against_the_provider() {
    let server = MockServer::start().await;
    let t = now();
    mock_guides(&server, t - T0).await;
    let mut s = Store::open_in_memory().unwrap();
    s.replace_live(&[("1".into(), "Türkiye".into())], &channels())
        .unwrap();
    let x = xtream(&server);
    let rep = epg::sync_guide(&x, &mut s, Duration::ZERO).await.unwrap();
    assert_eq!((rep.ids, rep.filled), (4, 2));
    assert_eq!(rep.errors.len(), 1, "{:?}", rep.errors); // ShowTVx.tr: 404, not mocked
    let nn = s.epg_now_next(&[101, 102, 103, 104], t).unwrap();
    assert_eq!(nn[0].now.as_ref().unwrap().title, "Kod Adı Kırlangıç");
    assert_eq!(nn[1].next.as_ref().unwrap().title, "Ana Haber");
    assert_eq!(nn[2].now.as_ref().unwrap().title, "Güneşin Doğduğu Yer");
    assert!(nn[3].now.is_none());
    // The provider goes down: the pass stops early and the stored guide stays.
    server.reset().await;
    Mock::given(path("/player_api.php"))
        .respond_with(ResponseTemplate::new(503))
        .expect(6) // 2 ids × 3 attempts, then the pass gives up
        .mount(&server)
        .await;
    let err = epg::sync_guide(&x, &mut s, Duration::ZERO)
        .await
        .unwrap_err();
    assert!(err.contains("pass stopped"), "{err}");
    let nn = s.epg_now_next(&[101], t).unwrap();
    assert_eq!(nn[0].now.as_ref().unwrap().title, "Kod Adı Kırlangıç");
    assert!(
        !err.contains("password=p") && !err.contains("username=u"),
        "{err}"
    );
}

async fn next_live(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Change>) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(c) = rx.recv().await {
            if c == Change::Live {
                return;
            }
        }
        panic!("sync thread ended");
    })
    .await
    .expect("no Change::Live");
}

#[tokio::test]
async fn sync_thread_refreshes_the_guide() {
    let server = MockServer::start().await;
    let t = now();
    mock_guides(&server, t - T0).await;
    let streams: Vec<Value> = channels()
        .iter()
        .map(|c| {
            json!({"num": c.num, "name": c.name, "stream_id": c.stream_id, "stream_icon": "",
                   "epg_channel_id": c.epg_id, "category_id": "1"})
        })
        .collect();
    Mock::given(path("/player_api.php"))
        .and(query_param("action", "get_live_streams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(streams))
        .mount(&server)
        .await;
    Mock::given(path("/player_api.php"))
        .and(query_param("action", "get_live_categories"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"category_id": "1", "category_name": "TR| TURKIYE"}])),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::parse(&format!(
        "[xtream]\nbase_url = \"{u}\"\nusername = \"u\"\npassword = \"p\"\n[paths]\ndb = \"{d}/ember.db\"\nart_dir = \"{d}/art\"\n",
        u = server.uri(),
        d = dir.path().display()
    ))
    .unwrap();
    cfg.warnings.clear();
    let db = cfg.db_path();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = SyncOptions {
        art: false,
        provider_pause: Duration::ZERO,
        ..Default::default()
    };
    let sync = SyncHandle::start_with(cfg, opts, move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    // The start-up full sync (its VOD part fails: not mocked) stores Live TV, then the
    // guide, each announced as Change::Live.
    next_live(&mut rx).await;
    next_live(&mut rx).await;
    let s = Store::open(&db).unwrap();
    let nn = s.epg_now_next(&[101, 103], now()).unwrap();
    assert_eq!(nn[0].now.as_ref().unwrap().title, "Kod Adı Kırlangıç");
    assert_eq!(nn[1].next.as_ref().unwrap().title, "ATV Ana Haber");
    let first = s.epg_synced().unwrap().unwrap();
    // On request.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    sync.refresh_epg();
    loop {
        next_live(&mut rx).await;
        if s.epg_synced().unwrap().unwrap() > first {
            break;
        }
    }
    drop(sync);
}

/// `cargo test --release -p ember-data --test epg -- --ignored --nocapture`
/// Worst case: every one of the 381 curated channels has its own guide (the real list has 74).
#[test]
#[ignore]
fn now_next_bench() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("ember.db");
    let t = now();
    {
        let mut s = Store::open(&db).unwrap();
        let chans: Vec<_> = (0..381)
            .map(|i| {
                ch(
                    1000 + i,
                    &format!("TR| CHANNEL {i} HD"),
                    &format!("Ch{i}.tr"),
                )
            })
            .collect();
        s.replace_live(&[("1".into(), "All".into())], &chans)
            .unwrap();
        let fetched: Vec<(String, Vec<EpgRow>)> = (0..381)
            .map(|i| {
                let mut rows = Vec::new();
                let mut start = t - 2 * 3600 - (i * 97) % 1800;
                while start < t + 24 * 3600 {
                    let len = 1200 + ((start / 60 + i) % 7) * 900;
                    rows.push(EpgRow {
                        start,
                        stop: start + len,
                        title: format!("Programme {start}"),
                        description: "x".repeat(150),
                    });
                    start += len;
                }
                (format!("Ch{i}.tr"), rows)
            })
            .collect();
        let n: usize = fetched.iter().map(|f| f.1.len()).sum();
        let keep: Vec<String> = fetched.iter().map(|f| f.0.clone()).collect();
        let t0 = Instant::now();
        s.replace_epg(&fetched, &keep, t).unwrap();
        println!(
            "stored {n} programmes for 381 channels in {:.0} ms",
            t0.elapsed().as_secs_f64() * 1e3
        );
        s.checkpoint().unwrap();
    }
    let ids: Vec<i64> = (0..381).map(|i| 1000 + i).collect();
    let s = Store::open(&db).unwrap();
    // The in-memory guide is built once per guide pass / channel list change.
    let t0 = Instant::now();
    s.prepare_epg().unwrap();
    let build = t0.elapsed().as_secs_f64() * 1e3;
    let t0 = Instant::now();
    let nn = s.epg_now_next(&ids, t).unwrap();
    let cold = t0.elapsed().as_secs_f64() * 1e3;
    assert!(nn.iter().all(|n| n.now.is_some() && n.next.is_some()));
    let mut worst = 0f64;
    for k in 0..20 {
        let t0 = Instant::now();
        let nn = s.epg_now_next(&ids, t + k * 600).unwrap();
        worst = worst.max(t0.elapsed().as_secs_f64() * 1e3);
        assert_eq!(nn.len(), 381);
    }
    let t0 = Instant::now();
    let fav = s.epg_now_next(&ids[..16], t).unwrap();
    let fav_ms = t0.elapsed().as_secs_f64() * 1e3;
    assert_eq!(fav.len(), 16);
    println!(
        "guide build {build:.2} ms; now/next for 381 channels: first call {cold:.2} ms, worst of 20 {worst:.2} ms; 16 channels {fav_ms:.3} ms"
    );
    assert!(cold.max(worst) < 5.0, "{cold:.2} / {worst:.2} ms");
}
