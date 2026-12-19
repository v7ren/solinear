//! Reed-Solomon erasure code over GF(2^8), SPEC.md "Video stream" section 7. Pure, no I/O.
//!
//! Field: x^8 + x^4 + x^3 + x^2 + 1 (0x11D), generator 2. Parity shard j is the field sum over data shards i of
//! inverse((P + i) ^ j) times shard i, byte by byte (a Cauchy matrix, so any K of the K+P shards suffice).
use crate::Result;

const fn tables() -> ([u8; 512], [u8; 256]) {
    let (mut exp, mut log) = ([0u8; 512], [0u8; 256]);
    let mut x = 1u16;
    let mut i = 0;
    while i < 255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8; // so mul needs no modulo
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x11D;
        }
        i += 1;
    }
    (exp, log)
}
const T: ([u8; 512], [u8; 256]) = tables();

pub fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        T.0[T.1[a as usize] as usize + T.1[b as usize] as usize]
    }
}

pub fn inv(a: u8) -> u8 {
    assert!(a != 0, "0 has no inverse");
    T.0[255 - T.1[a as usize] as usize]
}

/// Parity coefficient of data shard `i` in parity row `j`, for a block with `p` parity shards.
fn coef(p: usize, i: usize, j: usize) -> u8 {
    inv(((p + i) ^ j) as u8)
}

/// dst ^= c * src
fn add_scaled(dst: &mut [u8], c: u8, src: &[u8]) {
    if c != 0 {
        for (d, s) in dst.iter_mut().zip(src) {
            *d ^= mul(c, *s);
        }
    }
}

/// The `p` parity shards of equal-length data shards. The host's encoder; here to build blocks in tests.
pub fn encode(p: usize, data: &[Vec<u8>]) -> Vec<Vec<u8>> {
    encode_with(p, data, &|i, j| coef(p, i, j))
}

/// `encode` with a given matrix: `mat(i, j)` is the coefficient of data shard `i` in parity row `j` (audio has its own).
pub fn encode_with(p: usize, data: &[Vec<u8>], mat: &dyn Fn(usize, usize) -> u8) -> Vec<Vec<u8>> {
    (0..p)
        .map(|j| {
            let mut out = vec![0u8; data[0].len()];
            for (i, d) in data.iter().enumerate() {
                add_scaled(&mut out, mat(i, j), d);
            }
            out
        })
        .collect()
}

/// `shards` is the K data shards then the P parity shards, `None` where one did not arrive. Fills in the missing
/// data shards (parity is never rebuilt). Errors when fewer than K shards are present.
pub fn recover(k: usize, shards: &mut [Option<Vec<u8>>]) -> Result<()> {
    let p = shards.len().checked_sub(k).ok_or("fewer shards than data shards")?;
    recover_with(k, shards, &|i, j| coef(p, i, j))
}

/// `recover` with the matrix of `encode_with`. The matrix must keep every k x k choice of rows invertible.
pub fn recover_with(k: usize, shards: &mut [Option<Vec<u8>>], mat: &dyn Fn(usize, usize) -> u8) -> Result<()> {
    let p = shards.len().checked_sub(k).ok_or("fewer shards than data shards")?;
    if k == 0 || shards.len() > 255 {
        return Err("a block needs 1 to 255 shards".into());
    }
    let len = shards.iter().flatten().next().map_or(0, Vec::len);
    if shards.iter().flatten().any(|s| s.len() != len) {
        return Err("shards differ in length".into());
    }
    let missing: Vec<usize> = (0..k).filter(|&i| shards[i].is_none()).collect();
    let rows: Vec<usize> = (k..k + p).filter(|&r| shards[r].is_some()).take(missing.len()).collect();
    if rows.len() < missing.len() {
        return Err(format!("{} data shards missing, only {} parity shards arrived", missing.len(), rows.len()).into());
    }
    // Each chosen parity row minus the known data leaves coefficients over the missing shards only: solve m x m.
    let m = missing.len();
    let mut a = vec![vec![0u8; m]; m];
    let mut rhs: Vec<Vec<u8>> = Vec::with_capacity(m);
    for (r, &row) in rows.iter().enumerate() {
        let mut v = shards[row].clone().unwrap();
        for (i, s) in shards[..k].iter().enumerate() {
            let c = mat(i, row - k);
            match (s, missing.iter().position(|&x| x == i)) {
                (Some(d), _) => add_scaled(&mut v, c, d),
                (None, Some(col)) => a[r][col] = c,
                (None, None) => unreachable!(),
            }
        }
        rhs.push(v);
    }
    // Gauss-Jordan; a Cauchy submatrix is always invertible, so a missing pivot cannot happen.
    for col in 0..m {
        let piv = (col..m).find(|&r| a[r][col] != 0).ok_or("singular matrix")?;
        a.swap(col, piv);
        rhs.swap(col, piv);
        let s = inv(a[col][col]);
        a[col].iter_mut().for_each(|x| *x = mul(*x, s));
        rhs[col].iter_mut().for_each(|x| *x = mul(*x, s));
        let (pa, pr) = (a[col].clone(), rhs[col].clone());
        for r in (0..m).filter(|&r| r != col) {
            let f = a[r][col];
            if f != 0 {
                a[r].iter_mut().zip(&pa).for_each(|(x, y)| *x ^= mul(f, *y));
                add_scaled(&mut rhs[r], f, &pr);
            }
        }
    }
    for (&i, v) in missing.iter().zip(rhs) {
        shards[i] = Some(v);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};

    #[test]
    fn field_matches_the_spec_values() {
        assert_eq!((inv(1), inv(2), inv(3)), (0x01, 0x8E, 0xF4));
        assert_eq!(mul(2, 0x80), 0x1D); // x * x^7 reduces by 0x11D
        for a in 1..=255u8 {
            assert_eq!(mul(a, inv(a)), 1);
        }
        // SPEC: P=1 coefficients for i = 0, 1, 2; K=2, P=2 matrix rows.
        assert_eq!([coef(1, 0, 0), coef(1, 1, 0), coef(1, 2, 0)], [0x01, 0x8E, 0xF4]);
        assert_eq!([[coef(2, 0, 0), coef(2, 1, 0)], [coef(2, 0, 1), coef(2, 1, 1)]], [[0x8E, 0xF4], [0xF4, 0x8E]]);
    }

    fn block(k: usize, p: usize, len: usize) -> Vec<Vec<u8>> {
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64((k * 1000 + p) as u64);
        let mut all: Vec<Vec<u8>> = (0..k).map(|_| (0..len).map(|_| rng.gen()).collect()).collect();
        let parity = encode(p, &all);
        all.extend(parity);
        all
    }

    fn drop_and_recover(all: &[Vec<u8>], k: usize, drop: &[usize]) -> Result<()> {
        let mut s: Vec<Option<Vec<u8>>> = all.iter().cloned().map(Some).collect();
        drop.iter().for_each(|&i| s[i] = None);
        recover(k, &mut s)?;
        for i in 0..k {
            assert_eq!(s[i].as_ref().unwrap(), &all[i], "data shard {i} after dropping {drop:?}");
        }
        Ok(())
    }

    #[test]
    fn recovers_every_pattern_up_to_p_losses() {
        let (k, p) = (5, 3);
        let all = block(k, p, 40);
        for pattern in [&[][..], &[0], &[4], &[1, 3], &[0, 1, 2], &[2, 3, 4], &[0, 4, 5], &[0, 2, 6], &[1, 5, 6]] {
            drop_and_recover(&all, k, pattern).unwrap();
        }
        drop_and_recover(&block(1, 2, 8), 1, &[0]).unwrap();
        drop_and_recover(&block(200, 55, 16), 200, &(0..55).map(|i| i * 3).collect::<Vec<_>>()).unwrap();
    }

    #[test]
    fn too_many_losses_is_an_error() {
        let all = block(5, 2, 16);
        assert!(drop_and_recover(&all, 5, &[0, 1, 2]).is_err());
        assert!(drop_and_recover(&all, 5, &[0, 5, 6]).is_err());
    }
}
