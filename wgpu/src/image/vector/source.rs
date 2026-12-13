// Modified by enzUI contributors. See FORK.md.
use super::*;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Source {
    pub(crate) handle: svg::Handle,
    pub(super) tree: Arc<usvg::Tree>,
    pub(crate) work: usize,
    pub(crate) encoded_bytes: u64,
}
impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VectorSource")
            .field("handle", &self.handle)
            .field("work", &self.work)
            .field("encoded_bytes", &self.encoded_bytes)
            .finish_non_exhaustive()
    }
}
impl Source {
    pub(crate) fn size(&self) -> Size<u32> {
        let size = self.tree.size();
        Size::new(size.width() as u32, size.height() as u32)
    }
    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.tree) as usize
    }
    pub(crate) fn same_revision(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tree, &other.tree)
    }
}

pub(super) fn capture(
    handle: &svg::Handle,
    tree: &Arc<usvg::Tree>,
    encoded_bytes: u64,
) -> Option<Arc<Source>> {
    if encoded_bytes > 64 * 1024 * 1024 {
        return None;
    }
    let size = tree.size();
    if size.width() < 1.0 || size.height() < 1.0 {
        return None;
    }
    let mut work = 0usize;
    let mut pending = vec![(tree.root(), 0usize)];
    while let Some((group, depth)) = pending.pop() {
        if depth >= crate::core::renderer::presentation::MAX_DEPTH || !group.filters().is_empty() {
            return None;
        }
        // Clip paths and masks rasterize like groups, so their contents are
        // charged to the same work bound instead of refusing the source.
        let mut clip = group.clip_path();
        while let Some(path) = clip {
            work = work.checked_add(1)?;
            pending.push((path.root(), depth + 1));
            clip = path.clip_path();
        }
        let mut mask = group.mask();
        while let Some(layer) = mask {
            work = work.checked_add(1)?;
            pending.push((layer.root(), depth + 1));
            mask = layer.mask();
        }
        for node in group.children() {
            work = work.checked_add(1)?;
            match node {
                usvg::Node::Group(child) => pending.push((child.as_ref(), depth + 1)),
                usvg::Node::Path(path) => {
                    for _ in path.data().segments() {
                        work = work.checked_add(1)?;
                        if work > 1_048_576 {
                            return None;
                        }
                    }
                    for paint in path
                        .fill()
                        .map(resvg::usvg::Fill::paint)
                        .into_iter()
                        .chain(path.stroke().map(resvg::usvg::Stroke::paint))
                    {
                        work = work.checked_add(match paint {
                            usvg::Paint::Color(_) => 1,
                            usvg::Paint::LinearGradient(gradient) => gradient.stops().len(),
                            usvg::Paint::RadialGradient(gradient) => gradient.stops().len(),
                            usvg::Paint::Pattern(_) => return None,
                        })?;
                    }
                    if let Some(stroke) = path.stroke() {
                        work = work.checked_add(stroke.dasharray().map_or(0, <[f32]>::len))?;
                    }
                }
                _ => return None,
            }
            if work > 1_048_576 || pending.len() > crate::core::renderer::presentation::MAX_ITEMS {
                return None;
            }
        }
    }
    Some(Arc::new(Source {
        handle: handle.clone(),
        tree: tree.clone(),
        work,
        encoded_bytes,
    }))
}
