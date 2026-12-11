//! Interpolacao continua por segmento entre os dois ultimos pacotes (`Glide`)
//! e projecao `carrot(metres)` para manter `TASK_GO_STRAIGHT_TO_COORD` andando
//! naturalmente sem T-pose nem paradas bruscas.

use std::f32::consts::TAU;
use std::time::Instant;

const LEAD: f32 = 0.25;

#[derive(Debug, Clone, Copy)]
pub struct Glide {
    pub from: [f32; 3],
    pub from_h: f32,
    pub to: [f32; 3],
    pub to_h: f32,
    pub at: Instant,
    pub span: f32,
    pub seen: bool,
}

impl Glide {
    pub fn new(pos: [f32; 3], heading: f32, now: Instant) -> Self {
        Self {
            from: pos,
            from_h: heading,
            to: pos,
            to_h: heading,
            at: now,
            span: 0.05,
            seen: false,
        }
    }

    pub fn push_packet(&mut self, pos: [f32; 3], heading: f32, now: Instant) {
        if self.seen {
            self.from = self.to;
            self.from_h = self.to_h;
            self.span = now.duration_since(self.at).as_secs_f32().clamp(0.01, 0.5);
        }
        self.to = pos;
        self.to_h = heading;
        self.at = now;
        self.seen = true;
    }

    pub fn sample(&self, now: Instant) -> ([f32; 3], f32) {
        if !self.seen {
            return (self.to, self.to_h);
        }
        let age = now.duration_since(self.at).as_secs_f32().max(0.0);
        let t = (age / self.span.max(0.01)).min(1.0 + LEAD);
        let p = [
            self.from[0] + (self.to[0] - self.from[0]) * t,
            self.from[1] + (self.to[1] - self.from[1]) * t,
            self.from[2] + (self.to[2] - self.from[2]) * t,
        ];
        let mut h = self.from_h + shortest_angle(self.to_h - self.from_h) * t;
        h = h.rem_euclid(TAU);
        (p, h)
    }

    pub fn velocity(&self) -> [f32; 3] {
        let s = self.span.max(0.01);
        [
            (self.to[0] - self.from[0]) / s,
            (self.to[1] - self.from[1]) / s,
            (self.to[2] - self.from[2]) / s,
        ]
    }

    pub fn speed(&self) -> f32 {
        let v = self.velocity();
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
    }

    /// Projeta um alvo `metres` (ex.: 30 m) a frente na direcao horizontal do deslocamento,
    /// impedindo que `TASK_GO_STRAIGHT_TO_COORD` conclua e pare a animacao de caminhada.
    pub fn carrot(&self, metres: f32) -> Option<[f32; 3]> {
        let dx = self.to[0] - self.from[0];
        let dy = self.to[1] - self.from[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-3 {
            return None;
        }
        Some([
            self.to[0] + (dx / len) * metres,
            self.to[1] + (dy / len) * metres,
            self.to[2],
        ])
    }
}

fn shortest_angle(diff: f32) -> f32 {
    let mut d = (diff + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI;
    if d < -std::f32::consts::PI {
        d += TAU;
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn glide_interpolates_and_projects_carrot() {
        let t0 = Instant::now();
        let mut g = Glide::new([0.0, 0.0, 10.0], 0.0, t0);
        g.push_packet([0.0, 0.0, 10.0], 0.0, t0);
        let t1 = t0 + Duration::from_millis(100);
        g.push_packet([1.0, 0.0, 10.0], 0.2, t1);
        let (mid, _) = g.sample(t1 + Duration::from_millis(50));
        assert!((mid[0] - 0.5).abs() < 0.05);
        let c = g.carrot(30.0).unwrap();
        assert!((c[0] - 31.0).abs() < 0.01);
        assert!((g.speed() - 10.0).abs() < 0.1);
    }
}
