// Modified by enzUI contributors. See FORK.md.
use super::*;

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds {
    Bounds {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn admission_rejects_cycles_aliases_and_excessive_populations() {
    let leaf = Node {
        id: 1,
        layout: Layout::Fixed {
            recorded: rect(0.0, 0.0, 1.0, 1.0),
        },
        children: vec![],
    };
    let clip = rect(0.0, 0.0, 100.0, 100.0);
    assert!(matches!(
        Program::new(
            vec![Expression::Add(0, 0)],
            vec![leaf.clone()],
            vec![],
            [0, 0],
            clip
        ),
        Err(Error::Expression(0))
    ));
    assert!(matches!(
        Program::new(
            vec![Expression::Constant(0.0)],
            vec![leaf.clone(), leaf.clone()],
            vec![],
            [0, 0],
            clip
        ),
        Err(Error::DuplicateNode(1))
    ));
    let mut cycle = leaf.clone();
    cycle.children.push(0);
    assert!(matches!(
        Program::new(
            vec![Expression::Constant(0.0)],
            vec![cycle],
            vec![],
            [0, 0],
            clip
        ),
        Err(Error::Node(0))
    ));
    assert!(matches!(
        Program::new(
            vec![Expression::Constant(0.0); MAX_ITEMS + 1],
            vec![leaf],
            vec![],
            [0, 0],
            clip
        ),
        Err(Error::Budget)
    ));
}
