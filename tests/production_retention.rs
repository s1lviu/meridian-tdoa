use chrono::{DateTime, Duration, Utc};
use meridian_tdoa::{
    db::{Db, Query},
    evaluation,
    model::{Config, Emission},
};

#[test]
fn production_expires_live_observations_and_statistics_after_seven_days() {
    let config: Config = serde_json::from_str(include_str!("../config/production.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("retention.sqlite")).unwrap();
    let replay: Emission =
        serde_json::from_str(include_str!("../evidence/replay-result.json")).unwrap();
    let mut live = replay.clone();
    live.id = "live".into();
    live.mode = "live".into();
    let mut quiet = live.clone();
    quiet.id = "quiet".into();
    quiet.detected = false;
    quiet.hypotheses.clear();
    db.put_emissions(&[live, quiet, replay.clone()]).unwrap();

    let start: DateTime<Utc> = replay.start_utc.parse().unwrap();
    let end: DateTime<Utc> = replay.end_utc.parse().unwrap();
    let query = Query {
        start_ms: start.timestamp_millis(),
        end_ms: end.timestamp_millis(),
        mode: "live".into(),
        fault: false,
        low_hz: 0.,
        high_hz: 6e9,
        limit: 10,
    };
    let boundary = (end + Duration::days(7)).timestamp_millis();
    assert_eq!(db.prune(&config.retention, boundary).unwrap().0, 0);
    assert_eq!(db.map_window(&query).unwrap().total, 2);
    assert_eq!(
        evaluation::summary(&db, start, end).unwrap()[0]["observations"],
        2
    );
    assert_eq!(db.prune(&config.retention, boundary + 1).unwrap().0, 2);
    assert_eq!(db.map_window(&query).unwrap().total, 0);
    assert!(evaluation::summary(&db, start, end).unwrap().is_empty());
    assert!(db.emission(&replay.id).unwrap().is_some());
}
