//! Deliberately does not import `Backend`: the mock's own methods must work
//! without the trait in scope.

use kybernetra_cluster::mock::MockCluster;

#[test]
fn active_requests_is_an_inherent_method() {
    let cluster = MockCluster::new(vec![]);
    assert_eq!(cluster.active_requests(), 0);
}
