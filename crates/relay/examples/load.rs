//! Fills a world with players who wander, gather in a crowd and talk, then
//! reports what the relay needed for it and whether everyone heard the right
//! people. With `--converge`, everyone walks to the middle of a small world
//! instead, and the report is second by second.

mod client;

use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Barrier, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use beamspeak_relay::{Config, Place, PlayerId, Relay, Rules};
use clap::Parser;
use client::Client;

#[derive(Parser, Clone)]
struct Args {
    #[arg(long, default_value_t = 500)]
    players: u32,
    /// How many of them stand in one spot.
    #[arg(long, default_value_t = 200)]
    crowd: u32,
    /// Percentage who are talking at any time.
    #[arg(long, default_value_t = 20)]
    talking: u32,
    #[arg(long, default_value_t = 4)]
    workers: usize,
    #[arg(long, default_value_t = 8)]
    slots: usize,
    #[arg(long, default_value_t = 15.0)]
    range: f32,
    /// Side of the world.
    #[arg(long, default_value_t = 400.0)]
    size: f32,
    /// Start spread over 30 cells, each as wide as voices carry, and walk to
    /// where the middle ones meet. Replaces `--crowd` and `--size`.
    #[arg(long)]
    converge: bool,
    /// Protect synthetic Opus payloads with per-speaker SFrame keys.
    #[arg(long)]
    encrypted: bool,
    #[arg(long, default_value_t = 15)]
    seconds: usize,
    /// Threads that play the players.
    #[arg(long, default_value_t = 16)]
    threads: u32,
    #[arg(long, default_value = "127.0.0.1")]
    ip: IpAddr,
}

/// Positions change this often, as in a slow game.
const GAME_TICK: Duration = Duration::from_millis(100);
/// Meters per second.
const SPEED: f32 = 5.0;
/// How far people may move before a new decision reaches them.
const SLACK: f32 = 3.0;
/// Seconds before measuring, or before people converge.
const WARMUP: usize = 3;
/// Cells to converge from, along each side.
const GRID: [u32; 2] = [6, 5];
/// Sides of the area where people converge, and of the one for `--crowd`.
const SPOT: f32 = 6.0;
const CROWD: f32 = 12.0;

/// What a player's surroundings should sound like is worked out once in this
/// many packets, because it takes looking at everyone.
const CHECK_EVERY: u32 = 10;

#[derive(Default)]
struct Report {
    /// How many packets there would be if everyone always heard as many
    /// talkers in range as they have slots.
    expected: u64,
    received: u64,
    lost: u64,
    switches: u64,
    wrong_name: u64,
    too_far: u64,
    late_runs: u64,
    delays: Vec<f32>,
}

impl Report {
    fn add(&mut self, other: Self) {
        self.expected += other.expected;
        self.received += other.received;
        self.lost += other.lost;
        self.switches += other.switches;
        self.wrong_name += other.wrong_name;
        self.too_far += other.too_far;
        self.late_runs += other.late_runs;
        self.delays.extend(other.delays);
    }

    fn heard_percent(&self) -> f64 {
        self.received as f64 / self.expected as f64 * 100.0
    }

    /// The delay in milliseconds that this part of the packets stayed under.
    fn delay(&mut self, part: f64) -> f32 {
        self.delays.sort_unstable_by(f32::total_cmp);
        let index = (self.delays.len() as f64 * part) as usize;
        self.delays.get(index).copied().unwrap_or(f32::NAN)
    }
}

/// What the game knows, and the checks compare with.
struct World {
    positions: RwLock<Vec<[f32; 3]>>,
    talking: Vec<AtomicBool>,
    done: AtomicBool,
}

/// Small and repeatable.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn main() {
    let args = Args::parse();
    let rules = Rules {
        range: args.range,
        slots: args.slots,
    };
    let config = Config {
        address: args.ip,
        port: 0,
        workers: args.workers,
        rules,
    };
    let relay = Arc::new(Relay::start(config).unwrap());
    let world = Arc::new(World {
        positions: RwLock::new(vec![[0.0; 3]; args.players as usize]),
        talking: (0..args.players).map(|_| AtomicBool::new(false)).collect(),
        done: AtomicBool::new(false),
    });
    let ready = Arc::new(Barrier::new(args.threads as usize + 1));
    let start = Instant::now();

    let players: Vec<_> = (0..args.threads)
        .map(|index| {
            let (args, relay) = (args.clone(), Arc::clone(&relay));
            let (world, ready) = (Arc::clone(&world), Arc::clone(&ready));
            thread::spawn(move || {
                let ids = (0..args.players).filter(|id| id % args.threads == index);
                let mut clients: Vec<Client> = ids
                    .map(|index| {
                        let mut client =
                            Client::join(&relay, index + 1, (args.ip, 0).into(), args.slots, start);
                        if args.encrypted {
                            client.encrypt(args.players);
                        }
                        client
                    })
                    .collect();
                while !clients.iter().all(Client::is_connected) {
                    clients.iter_mut().for_each(|client| client.run(|_| {}));
                    thread::sleep(Duration::from_millis(2));
                }
                ready.wait();
                play(&args, &mut clients, &world)
            })
        })
        .collect();
    ready.wait();
    let game = {
        let (args, relay, world) = (args.clone(), Arc::clone(&relay), Arc::clone(&world));
        thread::spawn(move || wander(&args, &relay, &world))
    };
    println!("{} connected in {:.1?}", args.players, start.elapsed());
    thread::sleep(Duration::from_secs(WARMUP as u64));
    let before = cpu_seconds();
    let measured = Instant::now();
    thread::sleep(Duration::from_secs(args.seconds as u64));
    let seconds = measured.elapsed().as_secs_f64();
    let after = cpu_seconds();
    world.done.store(true, Relaxed);
    game.join().unwrap();

    let mut timeline: Vec<Report> = Vec::new();
    for thread in players {
        let reports = thread.join().unwrap();
        timeline.resize_with(timeline.len().max(reports.len()), Report::default);
        for (sum, report) in timeline.iter_mut().zip(reports) {
            sum.add(report);
        }
    }
    timeline.truncate(WARMUP + args.seconds);
    if args.converge {
        println!("second  voices  heard  switches  lost  delay ms: median   99%   worst");
        for (second, report) in timeline.iter_mut().enumerate() {
            let delays = [0.5, 0.99, 1.0 - f64::EPSILON].map(|part| report.delay(part));
            println!(
                "{second:6}  {:6.1}  {:4.0}%  {:8}  {:4}  {:16.1}  {:4.1}  {:6.1}",
                report.received as f64 / 50.0 / f64::from(args.players),
                report.heard_percent(),
                report.switches,
                report.lost,
                delays[0],
                delays[1],
                delays[2],
            );
        }
    }

    let mut total = Report::default();
    timeline
        .drain(WARMUP..)
        .for_each(|report| total.add(report));
    let rate = total.received as f64 / seconds;
    println!(
        "forwarded {rate:.0} packets/s, {:.1} voices per player, {:.1}% of what they should hear",
        rate / 50.0 / f64::from(args.players),
        total.heard_percent()
    );
    println!("lost {} of {}", total.lost, total.received + total.lost);
    println!(
        "delay ms: median {:.1}, 99% {:.1}, 99.9% {:.1}",
        total.delay(0.5),
        total.delay(0.99),
        total.delay(0.999)
    );
    println!(
        "{} voices changed; {} misnamed, {} out of range",
        total.switches, total.wrong_name, total.too_far
    );
    println!(
        "the players' own threads ran late {} times",
        total.late_runs
    );
    let mut names: Vec<_> = after.keys().collect();
    names.sort_unstable();
    for name in names {
        let used = after[name] - before.get(name).copied().unwrap_or_default();
        println!("cpu {name}: {:.0}%", used / seconds * 100.0);
    }
    assert_eq!((total.wrong_name, total.too_far), (0, 0));
}

/// Plays some of the players and reports on every second.
fn play(args: &Args, clients: &mut [Client], world: &World) -> Vec<Report> {
    let mut reports: Vec<Report> = Vec::new();
    // The last packet of each voice.
    let mut last: HashMap<(PlayerId, _), (PlayerId, u64)> = HashMap::new();
    let mut random = Random(u64::from(clients.first().map_or(0, |client| client.id - 1)) + 99);
    let begin = Instant::now();
    let mut next = begin;
    let mut frame = 0;
    while !world.done.load(Relaxed) {
        let second = begin.elapsed().as_secs() as usize;
        reports.resize_with(second + 1, Report::default);
        let report = &mut reports[second];
        let positions = world.positions.read().unwrap().clone();
        if Instant::now() >= next {
            if next.elapsed() > Duration::from_millis(10) {
                report.late_runs += 1;
            }
            next += Duration::from_millis(20);
            for client in &mut *clients {
                let talking = &world.talking[(client.id - 1) as usize];
                // Everyone talks or not for two seconds at a time.
                if frame % 100 == 0 {
                    talking.store(random.next() * 100.0 < args.talking as f32, Relaxed);
                }
                client.speak(talking.load(Relaxed));
                if frame % CHECK_EVERY == 0 {
                    let audible = audible(args, world, &positions, client.id - 1);
                    report.expected += (audible.min(args.slots) as u32 * CHECK_EVERY) as u64;
                }
            }
            frame += 1;
        }
        for client in &mut *clients {
            let id = client.id;
            client.run(|heard| {
                let now = (heard.speaker, heard.sequence);
                report.received += 1;
                match last.insert((id, heard.slot), now) {
                    Some((speaker, sequence)) if speaker == heard.speaker => {
                        report.lost += heard.sequence.saturating_sub(sequence + 1);
                    }
                    _ => report.switches += 1,
                }
                if heard.speaker != heard.announced {
                    report.wrong_name += 1;
                }
                if apart(&positions, id - 1, heard.speaker - 1) > args.range + SLACK {
                    report.too_far += 1;
                }
                if report.received.is_multiple_of(16) {
                    report.delays.push(heard.delay.as_secs_f32() * 1000.0);
                }
            });
        }
        thread::sleep(Duration::from_millis(1));
    }
    reports
}

fn apart(positions: &[[f32; 3]], a: PlayerId, b: PlayerId) -> f32 {
    let (a, b) = (positions[a as usize], positions[b as usize]);
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// How many talkers are in range of a player.
fn audible(args: &Args, world: &World, positions: &[[f32; 3]], id: PlayerId) -> usize {
    let others = (0..args.players).filter(|other| *other != id);
    let talkers = others.filter(|other| world.talking[*other as usize].load(Relaxed));
    talkers
        .filter(|other| apart(positions, id, *other) <= args.range)
        .count()
}

/// Moves everyone toward goals that change once they are reached.
fn wander(args: &Args, relay: &Relay, world: &World) {
    let mut random = Random(7);
    let mut within =
        |[x, z]: [f32; 2], side: f32| [x + random.next() * side, 0.0, z + random.next() * side];
    let middle = GRID.map(|cells| (cells as f32 * args.range - SPOT) / 2.0);
    let (corner, side) = match args.converge {
        true => (middle, SPOT),
        false => ([0.0; 2], CROWD),
    };
    let everywhere = |id| !args.converge && id >= args.crowd;
    let mut places: Vec<_> = (0..args.players)
        .map(|id| {
            let cell = [id % GRID[0], id / GRID[0] % GRID[1]];
            match args.converge {
                true => within(cell.map(|n| n as f32 * args.range), args.range),
                false if everywhere(id) => within([0.0; 2], args.size),
                false => within(corner, side),
            }
        })
        .collect();
    let mut goal = |id| match everywhere(id) {
        true => within([0.0; 2], args.size),
        false => within(corner, side),
    };
    let mut goals: Vec<_> = (0..args.players).map(&mut goal).collect();
    let begin = Instant::now();
    let step = SPEED * GAME_TICK.as_secs_f32();
    while !world.done.load(Relaxed) {
        let walking = !args.converge || begin.elapsed().as_secs() >= WARMUP as u64;
        let moves = (0..).zip(places.iter_mut().zip(&mut goals));
        for (id, (place, target)) in moves.filter(|_| walking) {
            let (dx, dz) = (target[0] - place[0], target[2] - place[2]);
            let distance = dx.hypot(dz);
            if distance <= step {
                *target = goal(id);
            } else {
                place[0] += dx / distance * step;
                place[2] += dz / distance * step;
            }
        }
        world.positions.write().unwrap().clone_from(&places);
        relay.update(|crowd| {
            for (id, &position) in (1..).zip(&places) {
                crowd.place(id, Place { room: 0, position });
            }
        });
        thread::sleep(GAME_TICK);
    }
}

/// What each of the relay's threads has used, from Linux.
fn cpu_seconds() -> HashMap<String, f64> {
    let threads = fs::read_dir("/proc/self/task").unwrap().flatten();
    let used = threads.filter_map(|thread| {
        let stat = fs::read_to_string(thread.path().join("stat")).ok()?;
        let (name, numbers) = stat.split_once('(')?.1.rsplit_once(") ")?;
        let numbers: Vec<&str> = numbers.split(' ').collect();
        let ticks = numbers[11].parse::<f64>().ok()? + numbers[12].parse::<f64>().ok()?;
        name.starts_with("voice")
            .then(|| (name.into(), ticks / 100.0))
    });
    used.collect()
}
