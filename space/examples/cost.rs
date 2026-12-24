//! What cutting the open space, a search and a sound cost, on a grid of rooms.
//!
//! `cargo run --release -p audio_space --example cost`

use std::sync::Arc;
use std::time::Instant;

use audio_space::{COLUMN, COLUMNS, Map, Mover, Search, Shut, TILE, Tile};

/// Rooms 8 m wide with a doorway in every wall, under a ceiling.
fn open_at([x, z]: [f64; 2]) -> &'static [[f64; 2]] {
    let [across, along] = [x, z].map(|v| v.rem_euclid(8.0));
    let is_wall = |across: f64, along: f64| across < 0.25 && !(3.0..4.5).contains(&along);
    if is_wall(across, along) || is_wall(along, across) {
        &[]
    } else {
        &[[0.0, 3.0]]
    }
}

fn main() {
    const TILES: i32 = 10;
    let began = Instant::now();
    let places = (0..TILES).flat_map(|z| (0..TILES).map(move |x| [x, z]));
    let tiles: Vec<_> = places
        .map(|place| {
            let tile = Tile::new(|column| {
                for index in 0..COLUMNS * COLUMNS {
                    let at = [index % COLUMNS, index / COLUMNS];
                    column(open_at([0, 1].map(|i| {
                        f64::from(place[i]) * TILE + (at[i] as f64 + 0.5) * COLUMN
                    })));
                }
            });
            (place, Arc::new(tile))
        })
        .collect();
    let ms = |began: Instant| began.elapsed().as_secs_f64() * 1e3;
    println!("a tile: {:.2} ms", ms(began) / f64::from(TILES * TILES));
    let began = Instant::now();
    let map = Map::new(tiles);
    let (boxes, openings) = map.size();
    println!(
        "a map of {boxes} boxes and {openings} openings: {:.1} ms",
        ms(began)
    );
    let middle = f64::from(TILES) * TILE / 2.0 + 2.0;
    let mut search = Search::new(&map, Shut::default(), [middle, 1.6, middle], 64.0);
    let began = Instant::now();
    for step in 0..20 {
        let x = middle + f64::from(step) * 0.1;
        search = Search::new(&map, Shut::default(), [x, 1.6, middle], 64.0);
    }
    let (corners, beams) = search.size();
    println!(
        "a search of {corners} corners and {beams} beams: {:.1} ms",
        ms(began) / 20.0
    );
    // A door in every other doorway, half open, and things that lie around.
    let things = (0..4000).map(|n| {
        let [i, j] = [n % 63, n / 63].map(f64::from);
        let wide = if n % 2 == 0 { 0.35 } else { 0.03 };
        Mover {
            centre: [i * 8.0 / 3.0 + 0.1, 1.0, j * 8.0 / 3.0 + 1.0],
            half: [[wide, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.35]],
        }
    });
    let things: Vec<Mover> = things.collect();
    let began = Instant::now();
    let shut = map.shut(things.iter().copied());
    println!(
        "4000 things that move, {} openings partly shut: {:.2} ms",
        shut.len(),
        ms(began)
    );
    let began = Instant::now();
    let mut bent = 0;
    for sound in 0..1000 {
        let away = |n: i32| f64::from((sound * n) % 80 - 40);
        let place = [middle + away(7), 1.6, middle + away(11)];
        bent += usize::from(search.hear(&map, place).before > 0.0);
    }
    println!(
        "a sound: {:.1} us ({bent} of 1000 around a corner)",
        ms(began)
    );
}
