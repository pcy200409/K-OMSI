//! K-OMSI: a timetable bus held up behind one that rests at a stop where there is no way round.
//!
//! A bus goes round one on its layover where the road lets it (`planning`: the lane beside,
//! the oncoming half). In a bay between two islands, one bus wide, there is nothing to pull
//! out onto: the buses behind stood there until the resting one got its next trip, a quarter
//! of an hour or more, and the queue grew back into the road. Such a bus is put on the road
//! just past the resting one, on its own way, where no player sees either place (that is
//! omsi-app's to say, as for `TrafficSim::hop`). Seen, it waits.

use super::*;

/// Seconds a bus stands behind a resting one before it is put past it: far longer than going
/// round it takes where that can be done.
pub const PAST_AFTER: f32 = 60.0;
/// How far past the first place that would do one is looked for (m).
const LOOK_ON: f32 = 100.0;
/// No vehicle on the move, and no player's, this near the place (m).
const CLEAR_OF_MOVING: f64 = 40.0;

/// A place on a bus's own way past the one resting ahead of it.
#[derive(Debug, Clone, Copy)]
pub struct PastResting {
    pub lane: usize,
    pub s: f32,
    /// The lane's place in the bus's route, and the lane before it.
    route_index: usize,
    prev: usize,
    /// Where that is.
    pub to: DVec3,
    /// The resting bus.
    pub resting: u64,
}

impl TrafficSim {
    /// Where car `i` could go on past the bus resting ahead of it; None when it is not held up
    /// by one, or its own stop, a red light or other vehicles leave no such place now.
    pub fn past_resting(&self, i: usize) -> Option<PastResting> {
        let car = self.cars.get(i)?;
        let st = &car.state;
        if !car.is_bus()
            || car.stopped < PAST_AFTER
            || car.is_rail()
            || car.gone
            || car.trip_done()
            || car.at_stop()
            || car.light_hold
            || car.yielding
            || car.passing.is_some()
            || st.change.is_some()
            || st.route.get(st.route_index) != Some(&st.lane)
        {
            return None;
        }
        let (id, gap) = car.lead_info?;
        let rest = self.index_of.get(&id).and_then(|&n| self.cars.get(n))?;
        if rest.id != id
            || gap > car.pass_room.max(8.0) + 3.0
            || rest.state.speed > 0.1
            || rest.standing_for(self.day_time) <= berths::HELD_LONG
        {
            return None;
        }
        // its origin past the resting bus's front, and not past its own next stop
        let first = st.front + gap + rest.state.rear + rest.state.front + st.rear + 3.0;
        let mut last = first + LOOK_ON;
        if let Some((ri, ss)) = car.next_stop() {
            last = last.min(st.route_distance(&self.net, ri, ss) - 5.0);
        }
        if last < first {
            return None;
        }
        let way = self.way_lanes(st, last + 20.0);
        let mut ri = st.route_index;
        for (k, &(lane, d)) in way.iter().enumerate() {
            if k > 0 {
                let red = self.light_at_entry(&way, k).is_some_and(|(c, li)| {
                    self.lights
                        .get(c)
                        .is_some_and(|ctl| !TrafficLightController::allows_go(ctl.state(li)))
                });
                ri += 1;
                // (a step onto the lane beside is a lane change it has still to make)
                if red || st.route.get(ri) != Some(&lane) {
                    return None;
                }
            }
            // (nor in the middle of a junction)
            if !self.net.crossings[lane].is_empty() {
                continue;
            }
            let len = self.net.lanes[lane].length();
            let mut at = first.max(d + 0.5);
            while at <= last && at - d < len - 0.5 {
                let s = at - d;
                let to = self.net.lanes[lane].at(s).0;
                if self.room_past(i, id, lane, s, to) {
                    let prev = if k > 0 { way[k - 1].0 } else { lane };
                    return Some(PastResting {
                        lane,
                        s,
                        route_index: ri,
                        prev,
                        to,
                        resting: id,
                    });
                }
                at += 5.0;
            }
        }
        None
    }

    /// Whether nothing stands or drives where car `i` would stand at `s` on `lane` (`to`). The
    /// resting bus is left out: how far past it that is has been measured along the way.
    fn room_past(&self, i: usize, resting: u64, lane: usize, s: f32, to: DVec3) -> bool {
        let reach = |st: &AiState| f64::from(st.front.max(st.rear));
        let own = reach(&self.cars[i].state) + 1.0;
        let away = |p: DVec3| (p - to).truncate().length();
        let cars = self.cars.iter().enumerate().all(|(j, c)| {
            j == i
                || c.id == resting
                || away(c.vehicle.position)
                    > if c.state.speed.abs() > 1.0 {
                        CLEAR_OF_MOVING
                    } else {
                        own + reach(&c.state)
                    }
        });
        cars && self
            .player
            .iter()
            .chain(&self.others_now)
            .all(|b| away(b.0) > CLEAR_OF_MOVING)
            && self.parked.get(&lane).is_none_or(|l| {
                l.iter()
                    .all(|&(ps, lat)| lat.abs() > 2.0 || f64::from((ps - s).abs()) > own + 3.0)
            })
    }

    /// Put bus `i` at `p` (`past_resting`, asked in this step): it goes on from there on the
    /// trip it is on, its stops as they were.
    pub fn go_past_resting(&mut self, i: usize, p: &PastResting) {
        let kind = motion_kind(self.net.lanes[p.lane].kind);
        let (net, time, car) = (&self.net, self.time, &mut self.cars[i]);
        let stood = car.stopped;
        let st = &mut car.state;
        st.prev_lane = (p.prev != p.lane).then_some(p.prev);
        st.lane = p.lane;
        st.s = p.s;
        st.route_index = p.route_index;
        st.speed = 0.0;
        st.acc = 0.0;
        st.lateral = 0.0;
        st.lateral_target = 0.0;
        st.lateral_ramp = (0.0, 0.0, 0.0, 1.0);
        st.planned_next = None;
        st.ahead.clear();
        st.plan_next(net);
        car.stopped = 0.0;
        car.progress = (car.state.odometer, 0.0);
        car.lead_info = None;
        car.lead_car = None;
        car.body = place_body(net, &car.state, &mut car.vehicle, kind);
        log::info!(
            "t={time:.1}: timetable bus {} stood {stood:.0} s behind bus {}, which rests at a stop with no way round: put past it at ({:.0}, {:.0}), out of sight",
            car.id,
            p.resting,
            p.to.x,
            p.to.y
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_traffic::service_tests::{Fixture, add_bus, add_car, road};

    fn index(t: &TrafficSim, id: u64) -> usize {
        t.cars.iter().position(|c| c.id == id).unwrap()
    }

    fn ticks(t: &mut TrafficSim, secs: f32) {
        for _ in 0..(secs / fixed_step::SIM_DT) as usize {
            t.tick(fixed_step::SIM_DT, None);
        }
    }

    /// Bus 1 at the end of its trip 300 m along a road with no way round it, bus 2 come up
    /// behind it, its next stop at `stop`.
    fn held_up(f: &Fixture, stop: f32) -> (TrafficSim, usize) {
        let mut t = road(f);
        t.net.lanes[0].no_overtaking = true;
        let resting = add_bus(&mut t, f, 1, 300.0, 0.0, 0.0);
        let i = index(&t, resting);
        let b = t.cars[i].bus.as_mut().unwrap();
        b.stops.clear();
        b.phase = Phase::TripDone;
        let coming = add_bus(&mut t, f, 2, 220.0, 8.0, 0.0);
        let i = index(&t, coming);
        t.cars[i].bus.as_mut().unwrap().stops[0].s = stop;
        ticks(&mut t, 40.0);
        assert!(t.past_resting(index(&t, coming)).is_none(), "too soon");
        ticks(&mut t, 50.0);
        let i = index(&t, coming);
        let c = &t.cars[i];
        assert!(
            c.state.s < 295.0 && c.stopped > PAST_AFTER,
            "at {:.1}, stood {:.0} s",
            c.state.s,
            c.stopped
        );
        (t, i)
    }

    #[test]
    fn a_bus_with_no_way_round_a_resting_one_goes_on_past_it() {
        let f = Fixture::new();
        let (mut t, i) = held_up(&f, 900.0);
        let p = t.past_resting(i).expect("a place past it");
        assert_eq!((p.lane, p.resting), (0, 1));
        let (front, rear) = (t.cars[i].state.front, t.cars[i].state.rear);
        assert!(p.s - rear > 300.0 + front && p.s < 340.0, "at {:.1}", p.s);
        t.go_past_resting(i, &p);
        assert!((t.cars[i].vehicle.position - p.to).truncate().length() < 1.0);
        assert_eq!(t.cars[i].next_stop(), Some((0, 900.0)));
        ticks(&mut t, 15.0);
        let i = index(&t, 2);
        assert!(
            t.cars[i].state.s > p.s + 30.0,
            "it drives on: at {:.1}",
            t.cars[i].state.s
        );
        assert!(t.cars[index(&t, 1)].trip_done(), "the other rests on");
    }

    #[test]
    fn it_is_not_put_past_its_own_stop_nor_onto_another_vehicle() {
        let f = Fixture::new();
        let (mut t, i) = held_up(&f, 900.0);
        let free = t.past_resting(i).unwrap();
        // something stands there: further on
        let other = add_car(&mut t, &f, 50, free.s, 0.0);
        let p = t.past_resting(i).unwrap();
        assert!(p.s > free.s + 5.0, "{:.1} after {:.1}", p.s, free.s);
        // something comes along there: not now
        let j = index(&t, other);
        t.cars[j].state.speed = 10.0;
        assert!(t.past_resting(i).is_none_or(|p| p.s > free.s + 35.0));
        t.cars[j].state.speed = 0.0;
        // its own stop is beside or just past the resting bus: it waits its turn there
        t.cars[i].bus.as_mut().unwrap().stops[0].s = 310.0;
        assert!(t.past_resting(i).is_none());
        // the bus ahead leaves in a moment
        t.cars[i].bus.as_mut().unwrap().stops[0].s = 900.0;
        let r = index(&t, 1);
        t.cars[r].bus.as_mut().unwrap().phase = Phase::Running;
        assert!(t.past_resting(i).is_none());
    }
}
