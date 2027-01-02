//! One `Connector` over the demo clusters and, when there is one, a kubeconfig.

use std::sync::Arc;

use futures::FutureExt as _;
use futures::future::{self, BoxFuture};
use kybernetra::session::Failure;

use crate::kube::KubeConnector;
use crate::mock::MockConnector;
use crate::settings::Store;
use crate::{Backend, Connector, ContextEntry, Source};

/// Routes by `entry.source`, never by name, so a kubeconfig context that is
/// called like a demo one cannot reach the wrong side.
pub struct Router {
    demo: MockConnector,
    kube: Option<KubeConnector>,
}

impl Router {
    pub fn new(demo: MockConnector, kube: Option<KubeConnector>) -> Self {
        Self { demo, kube }
    }
}

impl Connector for Router {
    fn connect(
        &self,
        entry: &ContextEntry,
        store: Store,
    ) -> BoxFuture<'static, Result<Arc<dyn Backend>, Failure>> {
        match (entry.source, &self.kube) {
            (Source::Demo, _) => self.demo.connect(entry, store),
            (Source::Kubeconfig, Some(kube)) => kube.connect(entry, store),
            (Source::Kubeconfig, None) => {
                future::ready(Err(Failure::Config("no kubeconfig loaded".into()))).boxed()
            }
        }
    }
}
