//! Overlap slow responses at a single BFS depth. Scope, robots and the
//! project's shared pacing clock apply before the first byte is requested.
//! Redirects and commits still follow frontier order on the main crawl thread.
use super::*;
use futures_util::{StreamExt, stream::FuturesUnordered};

impl Session<'_> {
    fn width(&self, remaining: u64) -> usize {
        // Reserve a full file allowance for every request, including the
        // eventual redirect target. Bound the batch on small-memory systems.
        let available = remaining.min(128 * 1024 * 1024) as usize;
        self.p.concurrency.min(available / self.p.max_file_bytes)
    }

    pub(super) fn prefetch(&mut self, db: &Connection, depth: u32, remaining: u64) -> Result<()> {
        let width = self.width(remaining);
        if width < 2 {
            return Ok(());
        }
        let mut stmt = db.prepare(
            "SELECT url FROM pages WHERE state='pending' AND depth=? ORDER BY rowid LIMIT ?",
        )?;
        let mut urls = Vec::new();
        for entry in stmt.query_map(params![depth, width as i64], |row| row.get::<_, String>(0))? {
            let url = Url::parse(&entry?)?;
            // Never speculate past another host, an unknown robots policy
            // or an excluded URL. Serial processing handles those boundaries.
            if !self.rules.scope(self.p, &url)
                || urls
                    .first()
                    .is_some_and(|first: &Url| first.origin() != url.origin())
                || !self
                    .robots
                    .get(&url.origin())
                    .is_some_and(|policy| policy.fresh() && robots::allows(&policy.rules, &url))
            {
                break;
            }
            urls.push(url);
        }
        if urls.len() < 2 {
            return Ok(());
        }
        drop(stmt);
        let transport = self.transport;
        let limit = self.p.max_file_bytes;
        drift_http::RUNTIME.block_on(async {
            let mut pending = FuturesUnordered::new();
            let mut index = 0;
            loop {
                if self.stop.load(Ordering::Relaxed) {
                    break;
                }
                if index > 0 && pending.is_empty() {
                    break;
                }
                tokio::select! {
                    biased;
                    Some((url,result)) = pending.next(), if !pending.is_empty() => {
                        if let Ok(response) = &result {Self::check_delay(db,response)?;}
                        self.ready.insert(url,result);
                    }
                    _=tokio::time::sleep_until(self.next.into()), if index<urls.len() => {
                        let url=&urls[index];
                        if !self.robots[&url.origin()].fresh() { break; }
                        index+=1;
                        self.next=Instant::now()+self.delay;
                        pending.push(async move {
                            (url.clone(),transport.pending(url,limit).await)
                        });
                    }
                    _=tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
            Ok(())
        })
    }
}
