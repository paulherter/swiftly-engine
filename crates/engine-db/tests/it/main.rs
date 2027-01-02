// The testkit contract tests run unchanged against engine-db: `engine_testkit` here is the shim.
mod acoustid;
mod activity;
mod artist_tags;
mod collections;
#[path = "../../../engine-testkit/tests/it/follow.rs"]
mod contract_follow;
#[path = "../../../engine-testkit/tests/it/fake_repos.rs"]
mod contract_repos;
#[path = "../../../engine-testkit/tests/it/sync.rs"]
mod contract_sync;
mod db;
mod delete_asks;
mod disk_full;
mod filters;
mod golden_upgrade;
mod identity;
mod invite;
mod issues;
mod live_change;
mod live_health;
mod livetv_preset;
mod music_affinity;
mod music_genres;
mod named_episodes;
#[path = "../../../engine-testkit/tests/it/notice_contract.rs"]
mod notice_contract;
mod notices;
mod notify;
mod search_perf;
mod security;
mod similar;
mod tags;
mod unread;
mod versions;
