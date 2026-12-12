//! Coach reads health's `/internal/v1` with its own token, for its one user
//! only, and turns health's types into its own. A stand-in health answers.

use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use coach::config::{HealthLink, health_link};
use coach::health;
use health_api::v1::{
    CurrentPlace, PLACE_NOW, PLACES, Place, PlaceId, RECOVERY, RECOVERY_HISTORY, Recovery,
    RecoveryRange, Stat, TOKEN_HEADER,
};

fn named(h: &HeaderMap) -> Result<(), StatusCode> {
    match h.get(TOKEN_HEADER).and_then(|v| v.to_str().ok()) {
        Some("coach-token") => Ok(()),
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

fn morning(as_of: &str) -> Recovery {
    Recovery {
        as_of: as_of.into(),
        sleep_hours: Some(7.5),
        hrv: Some(Stat {
            latest: 42.0,
            mean: 40.0,
            sd: 3.0,
            n: 27,
        }),
        resting_hr: None,
    }
}

async fn stand_in() -> String {
    let app = Router::new()
        .route(
            PLACES,
            get(|h: HeaderMap| async move {
                named(&h)?;
                Ok::<_, StatusCode>(Json(vec![Place {
                    id: PlaceId(7),
                    label: "Gym".into(),
                    amenity_label: Some("fitness_centre".into()),
                    named: true,
                    category: Some("leisure".into()),
                    last_seen_ts: Some(1_900_000_000),
                }]))
            }),
        )
        .route(
            PLACE_NOW,
            get(|h: HeaderMap| async move {
                named(&h)?;
                Ok::<_, StatusCode>(Json(Some(CurrentPlace {
                    id: PlaceId(7),
                    label: "Gym".into(),
                })))
            }),
        )
        .route(
            RECOVERY,
            get(|h: HeaderMap| async move {
                named(&h)?;
                Ok::<_, StatusCode>(Json(morning("2030-03-07")))
            }),
        )
        .route(
            RECOVERY_HISTORY,
            get(|h: HeaderMap, Query(r): Query<RecoveryRange>| async move {
                named(&h)?;
                Ok::<_, StatusCode>(Json(vec![morning(&r.from), morning(&r.to)]))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn link(url: String, token: &str) -> HealthLink {
    health_link(Some(url), Some(token.into()), Some("owner".into())).unwrap()
}

#[tokio::test]
async fn health_is_read_with_coachs_token_in_coachs_types() {
    let url = stand_in().await;
    let http = reqwest::Client::new();
    let l = link(url.clone(), "coach-token");

    let places = health::places(&http, &l).await;
    assert_eq!(places.len(), 1);
    assert!(places[0].is_trainable());
    assert_eq!(health::current_place(&http, &l).await, Some(PlaceId(7)));

    let r = health::recovery(&http, &l).await.unwrap();
    assert_eq!(r.sleep_hours, Some(7.5));
    assert_eq!(r.hrv.unwrap().n, 27);

    let from = NaiveDate::from_ymd_opt(2030, 3, 1).unwrap();
    let to = NaiveDate::from_ymd_opt(2030, 3, 7).unwrap();
    let days = health::recovery_history(&http, &l, from, to).await;
    let dates: Vec<NaiveDate> = days.iter().map(|d| d.as_of).collect();
    assert_eq!(dates, [from, to]);

    // Refused: empty, never an error to the coach request.
    let wrong = link(url, "guess");
    assert!(health::places(&http, &wrong).await.is_empty());
    assert_eq!(health::recovery(&http, &wrong).await.map(|_| ()), None);
}

#[test]
fn only_the_configured_user_reaches_health() {
    let l = link("http://h/".into(), "t");
    assert!(l.serves("owner"));
    assert!(!l.serves("someone-else"));
    assert_eq!(l.url, "http://h");
    // Without the user, there is no link at all.
    assert!(health_link(Some("http://h".into()), Some("t".into()), None).is_none());
}
