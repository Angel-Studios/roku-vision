//! Handler for `roku-vision instances`.

use rv_api::{InstanceDir, InstanceView, live_instances};
use rv_engine::Result;

use crate::context::Context;
use crate::output::Output;

/// Run `roku-vision instances`.
pub(crate) async fn run(ctx: &Context, output: &Output) -> Result<()> {
    let dir = InstanceDir::new(&ctx.config.paths.state_dir);
    let (live, notices) = live_instances(&dir, &ctx.config.profile).await?;
    output.notices(&notices);
    let mut views = Vec::with_capacity(live.len());
    for inst in live {
        let session = inst.client.session().await.ok();
        views.push(InstanceView::from_file(&inst.file, session.as_ref()));
    }
    output.result(&views)
}
