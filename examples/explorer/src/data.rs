//! Seeded clustered network generator (seed = 7), bit-identical to
//! `graph-explorer-Cytoscapejs/web/data.js` and `graph-explorer-rust/src/data.rs`.

pub struct Generated {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub score: Vec<f64>,
    pub src: Vec<u32>,
    pub dst: Vec<u32>,
}

struct Rand(u32);

impl Rand {
    fn next(&mut self) -> f64 {
        let mut s = self.0;
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        self.0 = s;
        s as f64 / 4_294_967_296.0
    }

    fn normal(&mut self) -> f64 {
        let a = self.next();
        let b = self.next();
        let c = self.next();
        let d = self.next();
        (a + b + c + d - 2.0) * 1.732_050_807_568_877_2
    }
}

pub fn generate(n: usize) -> Generated {
    let mut r = Rand(7);
    let k = 4usize.max(((n as f64).sqrt() / 4.0).floor() as usize);
    let side = 40.0 * (n as f64).sqrt();
    let cols = (k as f64 * 1.6).sqrt().ceil();
    let rows = (k as f64 / cols).ceil();
    let (mut cx, mut cy) = (vec![0.0; k], vec![0.0; k]);
    for c in 0..k {
        cx[c] = ((c as f64 % cols) + 0.5 + (r.next() - 0.5) * 0.6) * side * 1.6 / cols;
        cy[c] = ((c as f64 / cols).floor() + 0.5 + (r.next() - 0.5) * 0.6) * side / rows;
    }
    let spread = side / (k as f64).sqrt() / 4.0;
    let (mut x, mut y, mut score) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    let mut cluster = vec![0u32; n];
    let mut members: Vec<Vec<u32>> = vec![Vec::new(); k];
    let (mut src, mut dst) = (Vec::with_capacity(n + n / 4), Vec::with_capacity(n + n / 4));
    for i in 0..n {
        let c = if i < k {
            i
        } else {
            (r.next() * k as f64).floor() as usize
        };
        cluster[i] = c as u32;
        x[i] = cx[c] + r.normal() * spread;
        y[i] = cy[c] + r.normal() * spread;
        score[i] = r.next();
        if i > 0 {
            let own = &members[c];
            let j = if !own.is_empty() && r.next() < 0.95 {
                own[(r.next() * own.len() as f64).floor() as usize]
            } else {
                (r.next() * i as f64).floor() as u32
            };
            src.push(i as u32);
            dst.push(j);
        }
        members[c].push(i as u32);
    }
    for _ in 0..n / 4 {
        let a = (r.next() * n as f64).floor() as usize;
        let own = &members[cluster[a] as usize];
        let b = if r.next() < 0.9 {
            own[(r.next() * own.len() as f64).floor() as usize]
        } else {
            (r.next() * n as f64).floor() as u32
        };
        if a as u32 != b {
            src.push(a as u32);
            dst.push(b);
        }
    }
    Generated { x, y, score, src, dst }
}
