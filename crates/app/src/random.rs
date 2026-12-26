pub fn below(len: usize) -> usize {
    let bound = u32::try_from(len).unwrap_or(u32::MAX);
    let picked = unsafe { libc::arc4random_uniform(bound) };
    return usize::try_from(picked).unwrap_or(0);
}

pub fn unit() -> f64 {
    let picked = unsafe { libc::arc4random() };
    return f64::from(picked) / (f64::from(u32::MAX) + 1.0);
}
