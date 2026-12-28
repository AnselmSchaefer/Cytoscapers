/// CSR of the edges touching each node.
pub fn incidence(n: usize, src: &[u32], dst: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut off = vec![0u32; n + 1];
    for (&s, &t) in src.iter().zip(dst) {
        off[s as usize + 1] += 1;
        if s != t {
            off[t as usize + 1] += 1;
        }
    }
    for i in 0..n {
        off[i + 1] += off[i];
    }
    let mut fill = off.clone();
    let mut inc = vec![0u32; off[n] as usize];
    for (e, (&s, &t)) in src.iter().zip(dst).enumerate() {
        for v in [s, t].into_iter().take(if s == t { 1 } else { 2 }) {
            let v = v as usize;
            inc[fill[v] as usize] = e as u32;
            fill[v] += 1;
        }
    }
    (off, inc)
}
