//! Monitored channel, unknown emitters (`correlated_v1`). Nothing is assumed about who
//! transmits. The RF evidence of an emission is the same signal correlated between
//! synchronized receivers; each occupied sub-band (CFAR) is localized as its own emission.
use crate::{dsp, geo, iq, model::*, pipeline, protocol};
use anyhow::{Context, Result, ensure};
use chrono::{Duration, SecondsFormat, Utc};
use std::path::Path;

pub const PROFILE: &str = "correlated_v1";
/// Ground wave below this frequency: fully coherent 2 s windows. Above it (ionospheric
/// paths, Doppler of a fraction of a hertz) 0.25 s coherent sub-windows are combined.
const SKYWAVE_HZ: f64 = 3e6;

pub struct Analysis {
    pub emissions: Vec<Emission>,
    pub segments: Vec<dsp::Segment>,
    pub listened: Vec<String>,
}

#[derive(serde::Deserialize)]
struct Ft8Verification {
    profile: String,
    dial_hz: f64,
    iq_center_hz: f64,
    slots: Vec<SlotDecodes>,
}
#[derive(serde::Deserialize)]
struct SlotDecodes {
    slot_utc: chrono::DateTime<Utc>,
    receivers: Vec<ReceiverDecodes>,
}
#[derive(serde::Deserialize)]
struct ReceiverDecodes {
    decodes: Vec<DecodedTone>,
}
#[derive(serde::Deserialize)]
struct DecodedTone {
    audio_hz: f64,
}

#[derive(Default, serde::Serialize)]
struct Coverage {
    occupied: usize,
    overlapping_ft8: usize,
    correlated: usize,
    with_timing_cycle: usize,
    common_seconds: f64,
    synchronized_receivers: usize,
}

/// Aggregate receive-side coverage of additional signals in the same FT8 IQ.
pub fn ft8_coverage(path: &Path) -> Result<serde_json::Value> {
    let m: Manifest = serde_json::from_slice(&std::fs::read(path)?)?;
    pipeline::validate_manifest(&m)?;
    ensure!(
        m.review_timing_pairs
            && m.mode == "live"
            && m.kind == "amateur_digital"
            && m.capture_profile.as_deref() == Some(crate::ft8_tdoa::PROFILE),
        "Expected a new FT8 capture"
    );
    let proof: Ft8Verification = serde_json::from_slice(&std::fs::read(
        path.with_file_name("ft8-verification.json"),
    )?)?;
    ensure!(
        proof.profile == crate::ft8_tdoa::PROFILE
            && proof.dial_hz == m.frequency_hz
            && Some(proof.iq_center_hz) == m.iq_center_hz
            && (proof.iq_center_hz - proof.dial_hz - crate::ft8_tdoa::IQ_OFFSET_HZ).abs() < 0.1,
        "FT8 evidence does not match the recording"
    );
    let mut tones = Vec::new();
    for slot in proof.slots {
        for receiver in slot.receivers {
            for tone in receiver.decodes {
                tones.push((
                    slot.slot_utc.timestamp_millis(),
                    proof.dial_hz + tone.audio_hz,
                ));
            }
        }
    }
    let (_, coverage) = analyze_recording(path, &m, Some(&tones))?;
    Ok(serde_json::to_value(coverage)?)
}

pub fn analyze(path: &Path) -> Result<Analysis> {
    let m: Manifest = serde_json::from_slice(&std::fs::read(path)?)?;
    pipeline::validate_manifest(&m)?;
    ensure!(
        m.kind == "monitored_channel" && m.capture_profile.as_deref() == Some(PROFILE),
        "Channel analysis requires a monitored-channel capture"
    );
    Ok(analyze_recording(path, &m, None)?.0)
}

fn analyze_recording(
    path: &Path,
    m: &Manifest,
    ft8_tones: Option<&[(i64, f64)]>,
) -> Result<(Analysis, Coverage)> {
    let root = path
        .parent()
        .context("Missing capture directory")?
        .canonicalize()?;
    let mut tracks = vec![];
    let mut receivers = vec![];
    let mut excluded = vec![];
    for r in &m.receivers {
        let file = root.join(&r.file).canonicalize()?;
        ensure!(
            file.starts_with(&root),
            "Path outside the capture directory"
        );
        ensure!(
            pipeline::checksum(&iq::hashed_file(&file))? == r.sha256,
            "SHA-256 mismatch: {}",
            r.id
        );
        match iq::read(&file, m) {
            Ok(t) if t.sync_error.is_none() => {
                tracks.push(t);
                receivers.push(r.clone());
            }
            Ok(t) => excluded.push(RejectedReceiver {
                receiver: r.clone(),
                reason: t.sync_error.unwrap(),
            }),
            Err(e) => excluded.push(RejectedReceiver {
                receiver: r.clone(),
                reason: e.to_string(),
            }),
        }
    }
    let week = iq::gps_week_start(m)?;
    let start = tracks
        .iter()
        .map(|t| t.start())
        .fold(f64::NEG_INFINITY, f64::max)
        + 0.05;
    let end =
        (tracks.iter().map(|t| t.end()).fold(f64::INFINITY, f64::min) - 0.05).min(start + 120.);
    let center = m.iq_center_hz.unwrap_or(m.frequency_hz);
    let utc = |s: f64| {
        (chrono::DateTime::from_timestamp(week, 0).unwrap()
            + Duration::microseconds((s * 1e6) as i64)
            - Duration::seconds(m.gps_utc_offset_s))
        .to_rfc3339_opts(SecondsFormat::Millis, true)
    };
    let overlap = end - start;
    let fs = iq::FS;
    let n = (overlap.max(0.) * fs) as usize;
    let mut emissions = vec![];
    let mut segments = vec![];
    let mut coverage = Coverage {
        synchronized_receivers: tracks.len(),
        ..Coverage::default()
    };
    if tracks.len() >= 2 && overlap >= 6. {
        coverage.common_seconds = overlap;
        let unix_offset = (week - m.gps_utc_offset_s) as f64;
        let start_ms = ((unix_offset + start) * 1000.).floor() as i64;
        let end_ms = ((unix_offset + end) * 1000.).ceil() as i64;
        let known_tones: Vec<_> = ft8_tones
            .unwrap_or_default()
            .iter()
            .filter_map(|&(slot, tone)| (slot < end_ms && slot + 15_000 > start_ms).then_some(tone))
            .collect();
        let streams: Vec<Vec<_>> = tracks.iter().map(|t| t.resample(start, fs, n)).collect();
        let refs: Vec<&[_]> = streams.iter().map(|s| s.as_slice()).collect();
        segments = dsp::occupied(&refs, fs, 4800.);
        segments.sort_by(|a, b| b.peak_db.total_cmp(&a.peak_db));
        let coherent_s = if center < SKYWAVE_HZ { 2.0 } else { 0.25 };
        coverage.occupied = segments.len();
        for seg in &segments {
            let edge = ((seg.high_hz - seg.low_hz) * 0.1).max(20.);
            let guard = edge + fs / dsp::OCCUPANCY_FFT as f64;
            let spacing = crate::ft8::TONE_SPACING_HZ;
            if known_tones.iter().any(|tone| {
                center + seg.low_hz - guard <= tone + 7.5 * spacing
                    && center + seg.high_hz + guard >= tone - 0.5 * spacing
            }) {
                coverage.overlapping_ft8 += 1;
                continue;
            }
            let filtered: Vec<Vec<_>> = streams
                .iter()
                .map(|s| dsp::highpass(&dsp::bandpass(s, fs, seg.low_hz, seg.high_hz, edge)))
                .collect();
            let mut rx: Vec<RxResult> = receivers
                .iter()
                .zip(&tracks)
                .enumerate()
                .map(|(i, (r, t))| RxResult {
                    receiver: r.clone(),
                    confirmed: false,
                    used: false,
                    synchronized: true,
                    reason: None,
                    gps_age_max_s: t.max_age,
                    sample_rate_hz: t.actual_fs,
                    signal_score_db: seg.receiver_snr_db[i].unwrap_or(0.),
                    samples: n,
                })
                .collect();
            let mut pairs = vec![];
            for i in 0..rx.len() {
                for j in i + 1..rx.len() {
                    let p = dsp::correlate_with(
                        &rx[i].receiver.id,
                        &rx[j].receiver.id,
                        &filtered[i],
                        &filtered[j],
                        fs,
                        geo::distance(rx[i].receiver.position, rx[j].receiver.position)
                            / geo::C_KM_S,
                        coherent_s,
                    );
                    let mut p = p;
                    let clock = |r: &RxResult| r.receiver.timing_sigma_ns.unwrap_or(0.) / 1000.;
                    p.sigma_us =
                        (p.sigma_us.powi(2) + clock(&rx[i]).powi(2) + clock(&rx[j]).powi(2)).sqrt();
                    if p.accepted {
                        rx[i].confirmed = true;
                        rx[j].confirmed = true;
                    }
                    pairs.push(p);
                }
            }
            if ft8_tones.is_some() {
                if rx.iter().any(|r| r.confirmed) {
                    coverage.correlated += 1;
                    if !crate::timing_review::redundant_networks(&rx, &pairs).is_empty() {
                        coverage.with_timing_cycle += 1;
                    }
                }
                continue;
            }
            for r in rx.iter_mut().filter(|r| !r.confirmed) {
                r.reason = Some("Not correlated with another receiver in this sub-band".into());
            }
            let detected = rx.iter().any(|r| r.confirmed);
            let mid = (seg.low_hz + seg.high_hz) / 2.;
            let mut e = Emission {
                id: format!("{}-{:+.0}", m.id, mid),
                dataset_id: m.id.clone(),
                mode: m.mode.clone(),
                fault_injected: false,
                title: format!("Unknown emitter · {:.0} Hz wide", seg.high_hz - seg.low_hz),
                frequency_hz: center + mid,
                start_utc: utc(start),
                end_utc: utc(end),
                status: if detected {
                    "undetermined"
                } else {
                    "no_detection"
                }
                .into(),
                reason: (!detected)
                    .then(|| "Occupied sub-band, but no two receivers correlate on it".into()),
                identity: None,
                provenance: Evidence {
                    url: "https://github.com/s1lviu/meridian-tdoa/blob/main/docs/VALIDATION.md"
                        .into(),
                    note: format!(
                        "Sub-band {:.0}…{:.0} Hz detected by CFAR (P_fa 10⁻⁶ per bin) in this capture; RF evidence is pairwise correlation between synchronized receivers. Identity unknown.",
                        center + seg.low_hz,
                        center + seg.high_hz
                    ),
                },
                receivers: rx,
                pairs,
                estimate: None,
                hypotheses: vec![],
                detected,
                spectrum: vec![],
                processed_at: Utc::now().to_rfc3339(),
                timing_review: None,
                reference: Some(VerifiedReference {
                    node_utc: None,
                    profile: PROFILE.into(),
                    three_receivers: None,
                    cw: vec![],
                    ft8: None,
                }),
                excluded: excluded.clone(),
            };
            if detected {
                pipeline::locate_recorded(&mut e, m.review_timing_pairs);
                if e.estimate.is_some() {
                    e.reason = None;
                }
                let three = protocol::comparison(&e);
                if let Some(r) = e.reference.as_mut() {
                    r.three_receivers = three;
                }
            }
            emissions.push(e);
        }
    }
    if ft8_tones.is_none() {
        crate::store::atomic_json(
            &root.join("channel-detection.json"),
            &serde_json::json!({"profile":PROFILE,"iq_center_hz":center,"segments":segments,
            "excluded":excluded.iter().map(|x| serde_json::json!({"id":x.receiver.id,"reason":x.reason})).collect::<Vec<_>>(),
            "uses_transmitter_coordinates":false}),
        )?;
    }
    Ok((
        Analysis {
            emissions,
            segments,
            listened: receivers
                .into_iter()
                .filter(|_| tracks.len() >= 2 && overlap >= 6.)
                .map(|r| r.id)
                .collect(),
        },
        coverage,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustfft::num_complex::Complex;

    /// Five SigMF receivers with GNSS-PPS time bases record one unknown wideband emitter.
    #[test]
    fn unknown_wideband_emitter_in_sigmf_recordings_is_detected_and_located() {
        let dir = tempfile::tempdir().unwrap();
        let truth = Point {
            lat: 45.9,
            lon: 24.9,
        };
        let sites = [
            Point {
                lat: 47.6,
                lon: 22.0,
            },
            Point {
                lat: 44.0,
                lon: 21.9,
            },
            Point {
                lat: 43.8,
                lon: 27.6,
            },
            Point {
                lat: 47.9,
                lon: 27.4,
            },
            Point {
                lat: 46.2,
                lon: 25.6,
            },
        ];
        let fs = 48_000.; // SDR rate, channelized to 12 kHz by the reader
        let seconds = 14.;
        let n = (fs * seconds) as usize;
        let mut seed = 21u64;
        let mut u = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        // Emitter: band-limited noise 2 kHz wide around +1 kHz (a voice/digital-like signal).
        let src: Vec<Complex<f64>> = {
            let raw: Vec<_> = (0..n + 4000)
                .map(|_| {
                    let (a, b) = (u(), u());
                    Complex::from_polar((-2. * a.ln()).sqrt(), std::f64::consts::TAU * b)
                })
                .collect();
            dsp::bandpass(&raw, fs, 0., 2000., 100.)
        };
        let t0 = "2026-11-27T12:00:00";
        let mut receivers = vec![];
        for (i, p) in sites.iter().enumerate() {
            let delay = geo::distance(truth, *p) / geo::C_KM_S; // s
            let x: Vec<Complex<f64>> = (0..n)
                .map(|k| {
                    let s = dsp::sinc_at(&src, 2000. + k as f64 - delay * fs) * 0.2;
                    let (a, b) = (u(), u());
                    s + Complex::from_polar((-2. * a.ln()).sqrt() * 0.02, std::f64::consts::TAU * b)
                })
                .collect();
            // One PPS anchor per second.
            let anchors: Vec<(u64, String)> = (0..seconds as u64)
                .map(|s| {
                    (
                        s * fs as u64,
                        format!("{t0}.{:09}Z", 0).replace(":00.", &format!(":{:02}.", s)),
                    )
                })
                .collect();
            let meta = dir.path().join(format!("node{i}.sigmf-meta"));
            crate::sigmf::write(
                &meta,
                &format!("node{i}"),
                *p,
                fs,
                7.1e6,
                "gnss_pps",
                50.,
                &anchors,
                &x,
            )
            .unwrap();
            receivers.push(Receiver {
                id: format!("node{i}"),
                label: format!("synthetic node {i}"),
                independent_device: format!("node{i}"),
                position: *p,
                position_evidence: Evidence {
                    url: "https://example.org/synthetic".into(),
                    note: "synthetic".into(),
                },
                position_uncertainty_m: 0.,
                file: format!("node{i}.sigmf-meta"),
                sha256: pipeline::checksum(&crate::sigmf::data_path(&meta)).unwrap(),
                timing_sigma_ns: None,
            });
        }
        let m = Manifest {
            id: "ingest-synthetic".into(),
            title: "synthetic".into(),
            kind: "monitored_channel".into(),
            mode: "live".into(),
            frequency_hz: 7.1e6,
            capture_profile: Some(PROFILE.into()),
            iq_center_hz: Some(7.1e6),
            capture_utc: format!("{t0}Z"),
            gps_utc_offset_s: 18,
            provenance: Evidence {
                url: "https://example.org/synthetic".into(),
                note: "synthetic".into(),
            },
            emission_verified: false,
            review_timing_pairs: false,
            identity: None,
            receivers,
            rejected_receivers: vec![],
        };
        let path = dir.path().join("manifest.json");
        std::fs::write(&path, serde_json::to_vec(&m).unwrap()).unwrap();
        let a = analyze(&path).unwrap();
        let e = a
            .emissions
            .iter()
            .find(|e| (e.frequency_hz - 7.101e6).abs() < 600.)
            .unwrap_or_else(|| panic!("segments {:?}", a.segments));
        assert_eq!(e.receivers.iter().filter(|r| r.confirmed).count(), 5);
        let est = e.estimate.as_ref().expect("unique fix");
        let err = geo::distance(est.center, truth);
        eprintln!(
            "SigMF unknown emitter: error {err:.2} km, 95% radius {:.1} km",
            est.radius_km
        );
        assert!(err < 10.);
        // Reuse these synthetic samples as an FT8 capture containing an unrelated signal.
        let mut m = m;
        m.kind = "amateur_digital".into();
        m.capture_profile = Some(crate::ft8_tdoa::PROFILE.into());
        m.frequency_hz = m.iq_center_hz.unwrap() - crate::ft8_tdoa::IQ_OFFSET_HZ;
        m.review_timing_pairs = true;
        std::fs::write(&path, serde_json::to_vec(&m).unwrap()).unwrap();
        let evidence = dir.path().join("ft8-verification.json");
        let slot = |audio: f64| {
            serde_json::json!({"profile":crate::ft8_tdoa::PROFILE,"dial_hz":m.frequency_hz,
            "iq_center_hz":m.iq_center_hz,"slots":[{"slot_utc":format!("{t0}Z"),"receivers":[{"decodes":[{"audio_hz":audio}]}]}]})
        };
        std::fs::write(&evidence, serde_json::to_vec(&slot(0.)).unwrap()).unwrap();
        let side = ft8_coverage(&path).unwrap();
        assert!(
            side["correlated"].as_u64().unwrap_or(0) > 0,
            "Unmatched RF must count in the job coverage"
        );
        assert!(side["with_timing_cycle"].as_u64().unwrap_or(0) > 0);
        std::fs::write(evidence, serde_json::to_vec(&slot(2500.)).unwrap()).unwrap();
        let matched = ft8_coverage(&path).unwrap();
        assert!(matched["correlated"].as_u64().unwrap() < side["correlated"].as_u64().unwrap());
        assert!(matched.get("emissions").is_none());
        assert!(matched.get("estimate").is_none());
    }
}

#[cfg(test)]
mod ingest_tests {
    use super::*;
    use rustfft::num_complex::Complex;
    #[test]
    fn sigmf_ingest_builds_a_hashed_manifest_and_feeds_the_channel_pipeline() {
        let inbox = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let fs = 24_000.;
        let n = (fs * 8.) as usize;
        let mut seed = 77u64;
        let mut u = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let src: Vec<Complex<f64>> = {
            let raw: Vec<_> = (0..n + 2000)
                .map(|_| {
                    let (a, b) = (u(), u());
                    Complex::from_polar((-2. * a.ln()).sqrt(), std::f64::consts::TAU * b)
                })
                .collect();
            dsp::bandpass(&raw, fs, -1500., 500., 80.)
        };
        let truth = Point {
            lat: 50.1,
            lon: 14.4,
        };
        for (i, p) in [
            Point {
                lat: 51.5,
                lon: 12.0,
            },
            Point {
                lat: 48.6,
                lon: 13.0,
            },
            Point {
                lat: 49.4,
                lon: 17.0,
            },
        ]
        .iter()
        .enumerate()
        {
            let d = geo::distance(truth, *p) / geo::C_KM_S * fs;
            let x: Vec<Complex<f64>> = (0..n)
                .map(|k| dsp::sinc_at(&src, 1000. + k as f64 - d) * 0.3)
                .collect();
            let anchors = vec![(0u64, "2026-11-27T20:00:00.000000000Z".to_string())];
            crate::sigmf::write(
                &inbox.path().join(format!("n{i}.sigmf-meta")),
                &format!("n{i}"),
                *p,
                fs,
                145.8e6,
                "gpsdo",
                30.,
                &anchors,
                &x,
            )
            .unwrap();
        }
        let manifest = crate::sigmf::ingest(inbox.path(), store.path(), PROFILE, None, 18).unwrap();
        let m: Manifest = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        assert_eq!(m.receivers.len(), 3);
        assert!(
            m.receivers
                .iter()
                .all(|r| r.timing_sigma_ns == Some(30.) && r.sha256.len() == 64)
        );
        let a = analyze(&manifest).unwrap();
        let e = a
            .emissions
            .iter()
            .find(|e| e.detected)
            .expect("correlated emission");
        assert_eq!(e.receivers.iter().filter(|r| r.confirmed).count(), 3);
        // Three receivers: a correlated, timed emission, but never a unique position.
        assert!(e.estimate.is_none());
    }
}
