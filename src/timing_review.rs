//! Extra review of incomplete timing networks in newly measured, verified transmissions.
use crate::{
    calibration, ft8_tdoa, geo, ibp,
    model::{Emission, Estimate, Pair, RxResult, TimingReview},
    protocol,
};
use std::collections::HashSet;

fn connected_groups(rx: &[RxResult], edges: &[Pair]) -> Vec<Vec<usize>> {
    let mut neighbours = vec![Vec::new(); rx.len()];
    for p in edges.iter().filter(|p| p.accepted) {
        let site = |id: &str| rx.iter().position(|r| r.receiver.id == id);
        if let (Some(a), Some(b)) = (site(&p.a), site(&p.b)) {
            neighbours[a].push(b);
            neighbours[b].push(a);
        }
    }
    let mut seen = vec![false; rx.len()];
    let mut groups = Vec::new();
    for i in 0..rx.len() {
        if seen[i] {
            continue;
        }
        seen[i] = true;
        let mut group = vec![i];
        let mut at = 0;
        while at < group.len() {
            for &j in &neighbours[group[at]] {
                if !seen[j] {
                    seen[j] = true;
                    group.push(j);
                }
            }
            at += 1;
        }
        groups.push(group);
    }
    groups
}

fn verified_transmission(e: &Emission) -> bool {
    e.reference
        .as_ref()
        .is_some_and(|r| match r.profile.as_str() {
            // reference_view verified the DCF77 phase code against each receiver's IQ hash.
            protocol::PROFILE => true,
            ibp::PROFILE => e.identity.is_some() && r.cw.iter().any(|x| x.cw.accepted),
            ft8_tdoa::PROFILE => {
                e.identity.is_some()
                    && r.ft8
                        .as_ref()
                        .is_some_and(|ft8| ft8.receivers.iter().any(|x| x.decoded))
            }
            _ => false,
        })
}

fn cycles_close(rx: &[RxResult], edges: &[Pair]) -> bool {
    let mut graph = vec![vec![]; rx.len()];
    let mut obs = Vec::new();
    for p in edges {
        let a = rx.iter().position(|r| r.receiver.id == p.a).unwrap();
        let b = rx.iter().position(|r| r.receiver.id == p.b).unwrap();
        let variance = p.sigma_us.powi(2);
        graph[a].push((b, p.delay_us, variance));
        graph[b].push((a, -p.delay_us, variance));
        obs.push(geo::Tdoa {
            a: rx[a].receiver.position,
            b: rx[b].receiver.position,
            delay_us: p.delay_us,
            sigma_us: p.sigma_us,
        });
    }
    // Cauchy–Schwarz: a total squared normalized closure residual <= 25 certifies
    // the 5-sigma bound on every cycle, including cycles with edges in common.
    let sites: Vec<_> = rx.iter().map(|r| r.receiver.position).collect();
    if geo::reduce(&sites, &obs).is_some_and(|r| r.closure_chi2 <= 25.) {
        return true;
    }
    fn walk(graph: &[Vec<(usize, f64, f64)>], path: &mut Vec<usize>, sum: f64, var: f64) -> bool {
        let here = *path.last().unwrap();
        for &(next, delay, variance) in &graph[here] {
            if next == path[0] && path.len() >= 3 && path[1] < here {
                if (sum + delay).abs() > (5. * (var + variance).sqrt()).max(250.) {
                    return false;
                }
            } else if next > path[0] && !path.contains(&next) {
                path.push(next);
                let ok = walk(graph, path, sum + delay, var + variance);
                path.pop();
                if !ok {
                    return false;
                }
            }
        }
        true
    }
    (0..rx.len()).all(|start| walk(&graph, &mut vec![start], 0., 0.))
}

fn compatible(a: &Estimate, b: &Estimate) -> bool {
    let shift = geo::distance(a.center, b.center);
    shift < 1e-6
        || (shift <= a.radius_km.min(b.radius_km)
            && calibration::contains(&a.polygon, b.center)
            && calibration::contains(&b.polygon, a.center))
}

type ReviewError = (&'static str, String);

fn fit_verified(
    rx: &[RxResult],
    pairs: &mut [Pair],
    omissions: &mut usize,
) -> Result<Vec<Estimate>, ReviewError> {
    let mut independent = HashSet::new();
    let mut links = HashSet::new();
    if !rx.iter().all(|r| {
        !r.receiver.independent_device.is_empty()
            && independent.insert(&r.receiver.independent_device)
    }) || !pairs.iter().all(|p| {
        p.a != p.b
            && p.delay_us.is_finite()
            && p.sigma_us.is_finite()
            && p.sigma_us > 0.
            && links.insert(if p.a < p.b {
                (p.a.as_str(), p.b.as_str())
            } else {
                (p.b.as_str(), p.a.as_str())
            })
    }) {
        return Err((
            "inconsistent",
            "Duplicate or invalid timing evidence.".into(),
        ));
    }
    if !cycles_close(rx, pairs) {
        return Err((
            "inconsistent",
            "The accepted delays fail cycle closure.".into(),
        ));
    }
    let fit = geo::locate(rx, pairs).map_err(|e| ("undetermined", e.to_string()))?;
    if fit.len() != 1 {
        return Ok(fit);
    }
    for i in 0..pairs.len() {
        *omissions += 1;
        pairs[i].accepted = false;
        let mut eligible = connected_groups(rx, pairs)
            .into_iter()
            .filter(|g| g.len() >= 4);
        let result = eligible
            .next()
            .filter(|_| eligible.next().is_none())
            .and_then(|indices| {
                let kept: Vec<_> = indices.into_iter().map(|j| rx[j].clone()).collect();
                geo::locate(&kept, pairs).ok()
            });
        pairs[i].accepted = true;
        if !result.is_some_and(|v| v.len() == 1 && compatible(&fit[0], &v[0])) {
            return Err((
                "unstable",
                "A unique region did not survive removal of a receiver-pair delay.".into(),
            ));
        }
    }
    Ok(fit)
}

pub(crate) fn redundant_networks<'a>(
    heard: &[RxResult],
    pairs: &'a [Pair],
) -> Vec<(Vec<usize>, Vec<&'a Pair>)> {
    let mut networks = vec![];
    for group in connected_groups(heard, pairs)
        .into_iter()
        .filter(|g| g.len() >= 4)
    {
        let ids: HashSet<_> = group
            .iter()
            .map(|&i| heard[i].receiver.id.as_str())
            .collect();
        let edges: Vec<_> = pairs
            .iter()
            .filter(|p| p.accepted && ids.contains(p.a.as_str()) && ids.contains(p.b.as_str()))
            .collect();
        if edges.len() >= group.len() {
            networks.push((group, edges));
        }
    }
    networks
}

pub(crate) fn review(e: &mut Emission, clique_size: usize) {
    let usable = e.receivers.iter().filter(|r| r.confirmed && r.synchronized);
    if usable.clone().nth(clique_size.max(3)).is_none() {
        return;
    }
    let heard: Vec<_> = usable.cloned().collect();
    let mut networks = redundant_networks(&heard, &e.pairs);
    if networks.is_empty() || (networks.len() == 1 && networks[0].0.len() <= clique_size) {
        return;
    }
    let mut review = TimingReview {
        outcome: String::new(),
        receivers: networks.iter().map(|(g, _)| g.len()).sum(),
        accepted_pairs: networks.iter().map(|(_, p)| p.len()).sum(),
        omissions_tested: 0,
    };
    if !verified_transmission(e) {
        review.outcome = "unidentified".into();
        e.reason = Some("Unidentified transmission with additional synchronized timing pairs available for review.".into());
    } else if networks.len() != 1 {
        review.outcome = "multiple_networks".into();
        e.reason =
            Some("Several disconnected receiver groups have redundant timing evidence.".into());
    } else {
        let (group, edges) = networks.pop().unwrap();
        let mut rx: Vec<_> = group.into_iter().map(|i| heard[i].clone()).collect();
        for r in &mut rx {
            r.used = true;
        }
        // The solver consumes the measured delays and uncertainties, not correlation traces.
        let mut pairs: Vec<_> = edges
            .into_iter()
            .map(|p| Pair {
                a: p.a.clone(),
                b: p.b.clone(),
                delay_us: p.delay_us,
                sigma_us: p.sigma_us,
                accepted: true,
                coherence: p.coherence,
                peak_ratio: p.peak_ratio,
                windows: p.windows,
                correlation: vec![],
            })
            .collect();
        match fit_verified(&rx, &mut pairs, &mut review.omissions_tested) {
            Ok(mut solutions) if !solutions.is_empty() => {
                let used: HashSet<_> = rx.iter().map(|r| &r.receiver.id).collect();
                for r in &mut e.receivers {
                    r.used = used.contains(&r.receiver.id);
                }
                if solutions.len() == 1 {
                    let mut fit = solutions.pop().unwrap();
                    fit.uncertainty_note.push_str(" The unique region remained compatible after omitting each accepted pair separately.");
                    e.estimate = Some(fit);
                    e.hypotheses.clear();
                    e.reason = None;
                    e.status = "located".into();
                    review.outcome = "stable".into();
                } else {
                    e.hypotheses = solutions;
                    e.reason =
                        Some("The connected timing network supports multiple regions.".into());
                    review.outcome = "ambiguous".into();
                }
            }
            Ok(_) => {
                review.outcome = "undetermined".into();
                e.reason = Some("The connected timing network has no bounded region.".into());
            }
            Err((outcome, reason)) => {
                review.outcome = outcome.into();
                e.reason = Some(reason);
            }
        }
    }
    e.timing_review = Some(review);
}
