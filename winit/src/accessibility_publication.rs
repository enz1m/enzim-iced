// Modified by enzUI contributors. See FORK.md.
pub(crate) fn collect_if_ready<C: ?Sized, T>(
    active: bool,
    context: &mut C,
    prepare: impl FnOnce(&mut C) -> bool,
    collect: impl FnOnce(&mut C) -> Option<T>,
) -> Option<T> {
    if !active || !prepare(context) {
        return None;
    }
    collect(context)
}
