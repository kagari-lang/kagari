//! Keep the persistent pointer array. Return each temporary update by value.

use kagari::KagariValue;

#[derive(KagariValue)]
pub(super) struct Player {
    base: i32,
    gear: i32,
    energy: i32,
    buff: i32,
}

struct Update {
    energy: i32,
    buff: i32,
    points: i32,
}

pub(super) fn players(count: i32, seed: i32) -> impl Iterator<Item = Player> {
    (0..count).map(move |slot| Player {
        base: 20 + (seed + slot * 7) % 31,
        gear: (seed + slot * 3) % 10,
        energy: (seed + slot * 13) % 200,
        buff: slot % 5,
    })
}

impl Player {
    fn resolve(&self, pulse: i32) -> Update {
        let mut buff = self.buff;
        if (self.gear + pulse) % 17 == 0 {
            buff = 10;
        } else if buff > 0 {
            buff -= 1;
        }
        let mut power = self.base + self.gear;
        if buff > 0 {
            power += 13;
        }
        let mut energy = self.energy + power;
        let mut points = 0;
        if energy >= 200 {
            energy -= 200;
            points = power + pulse;
        }
        Update {
            energy,
            buff,
            points,
        }
    }

    pub(super) fn state(&self) -> i32 {
        self.energy + 200 * (self.buff + 11 * (self.gear + 10 * self.base))
    }
}

pub(super) fn tick(rows: &mut [Box<Player>], pulse: i32) -> i32 {
    let mut total = 0;
    for p in rows {
        let update = p.resolve(pulse);
        p.energy = update.energy;
        p.buff = update.buff;
        total += update.points;
    }
    total
}
