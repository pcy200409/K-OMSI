//! Giving way after a halt and by length: a heavy vehicle at a side road, the order of
//! arrival at an all-way stop (`TrafficLaws::all_way_stop`).

use super::scenario_tests::{Fixture, add_car};
use super::*;
use crate::ai_traffic::setup::RandomTypes;

/// Traffic on `net` without lights.
fn plain(f: &Fixture, mut net: Network) -> TrafficSim {
    net.build_grid();
    net.compute_reach();
    let random = RandomTypes {
        types: Vec::new(),
        groups: Vec::new(),
        group_curves: false,
        group_uvg: Vec::new(),
        uvg_defaults: Vec::new(),
    };
    TrafficSim::assemble(
        &f.dir,
        net,
        random,
        Vec::new(),
        HashMap::new(),
        (Vec::new(), Vec::new()),
        Vec::new(),
        (1.0, 0),
        0,
    )
}

/// A car put on `lane` at `s` driving at `v` (not slowed down for being placed).
fn car(t: &mut TrafficSim, f: &Fixture, lane: usize, s: f32, seed: u64, v: f32) -> u64 {
    let id = add_car(t, f, lane, s, seed, Some(v));
    let c = t.cars.iter_mut().find(|c| c.id == id).unwrap();
    c.fresh = 0.0;
    c.state.speed = v;
    id
}

fn get(t: &TrafficSim, id: u64) -> &AiCar {
    t.cars
        .iter()
        .find(|c| c.id == id)
        .expect("the car is still there")
}

/// Holds car `id` where it is.
fn hold_still(t: &mut TrafficSim, id: u64) {
    if let Some(c) = t.cars.iter_mut().find(|c| c.id == id) {
        c.state.speed = 0.0;
        c.state.max_speed_kmh = 0.0;
    }
}

/// The side road's car standing at its line (`heavy`: 8 m longer and half the pull, as a
/// bus or a lorry), the main road's coming at 12 m/s `d` m from the meeting place: does the
/// side road's set off before the main road's is past?
fn goes_before(d: f32, heavy: bool) -> bool {
    let f = Fixture::new();
    let mut t = plain(&f, super::scenario_tests::side_road());
    let side = car(&mut t, &f, 3, 96.0, 0x61, 0.0);
    let max = get(&t, side).state.max_speed_kmh;
    for _ in 0..(3.0 / super::fixed_step::SIM_DT) as usize {
        hold_still(&mut t, side);
        t.tick(super::fixed_step::SIM_DT, None);
    }
    let c = t.cars.iter_mut().find(|c| c.id == side).unwrap();
    c.state.max_speed_kmh = max;
    if heavy {
        c.tail += 8.0;
        c.state.accel *= 0.5;
    }
    let main = car(&mut t, &f, 0, 200.0 - d, 0x62, 12.0);
    for _ in 0..(20.0 / super::fixed_step::SIM_DT) as usize {
        t.tick(super::fixed_step::SIM_DT, None);
        let main_past = t.cars.iter().find(|c| c.id == main).is_none_or(|c| {
            c.state.lane == 2 || (c.state.lane == 1 && c.state.s - c.state.rear > 12.0)
        });
        if get(&t, side).state.speed > 1.0 {
            return !main_past;
        }
        if main_past {
            return false;
        }
    }
    false
}

/// A long, slow vehicle at a side road waits for a bigger gap in the main road's traffic
/// than a car: its own length and pull are in the time it needs to clear the way.
#[test]
fn a_heavy_vehicle_waits_for_a_bigger_gap_at_a_side_road() {
    let gap = |heavy| {
        (20..=200)
            .step_by(5)
            .find(|&d| goes_before(d as f32, heavy))
    };
    let (car_gap, heavy_gap) = (gap(false).expect("a car goes"), gap(true).expect("it goes"));
    assert!(
        heavy_gap >= car_gap + 15,
        "a car goes before the main road's car {car_gap} m off, the heavy one {heavy_gap} m"
    );
}

/// A crossroads with a stop sign on every approach, the laws of `country`; cars straight
/// on, put on the roads in (0..4) at (lane, s). The time each halted at its line and the
/// time each went in.
