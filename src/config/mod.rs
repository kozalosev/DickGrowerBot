use crate::pub_use_modules;

mod shrink;
mod caches;

pub_use_modules!(
    app,
    bot,
    toggles,
    announcements,
    self_destruction,
    throttle,
    rate_limit,
    incrementor,
    env,
    help,
    integrations,
    observability,
    cache);

#[cfg(test)]
mod tests;
