//! `FakeNotices` follows the `NoticeRepo` contract.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::Id;
use engine_testkit::FakeNotices;

#[test]
fn the_fake_follows_the_contract() {
    crate::notice_contract::contract(
        &FakeNotices::new(),
        Id::from_bytes([0xa1; 16]),
        Id::from_bytes([0xb2; 16]),
    );
}

#[test]
fn the_fake_follows_the_contract_of_the_way_to_a_phone() {
    crate::notice_contract::push_contract(
        &FakeNotices::new(),
        Id::from_bytes([0xa1; 16]),
        Id::from_bytes([0xb2; 16]),
    );
}

#[test]
fn a_push_put_off_while_the_clock_ran_ahead_is_due_in_the_fake_too() {
    crate::notice_contract::push_clock_contract(&FakeNotices::default(), Id::from_bytes([1; 16]));
}
