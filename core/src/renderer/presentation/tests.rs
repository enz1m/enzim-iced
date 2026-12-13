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

fn input(node: u64, value: f32) -> Input {
    Input {
        node,
        values: [value, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0],
        available: 0x0f,
    }
}

fn flow() -> Arc<Program> {
    Arc::new(
        Program::new(
            vec![
                Expression::Constant(0.0),
                Expression::ViewportWidth,
                Expression::Driver {
                    node: 900,
                    channel: 0,
                },
                Expression::Driver {
                    node: 901,
                    channel: 0,
                },
                Expression::Subtract(1, 2),
                Expression::Constant(7.0),
            ],
            vec![
                Node {
                    id: 1,
                    layout: Layout::Fixed {
                        recorded: rect(0.0, 0.0, 80.0, 20.0),
                    },
                    children: vec![],
                },
                Node {
                    id: 2,
                    layout: Layout::Fixed {
                        recorded: rect(90.0, 0.0, 80.0, 30.0),
                    },
                    children: vec![],
                },
                Node {
                    id: 3,
                    layout: Layout::Fixed {
                        recorded: rect(180.0, 0.0, 80.0, 10.0),
                    },
                    children: vec![],
                },
                Node {
                    id: 4,
                    layout: Layout::Flow {
                        width: Some(4),
                        height: None,
                        column_gap: 3,
                        row_gap: 5,
                    },
                    children: vec![0, 1, 2],
                },
            ],
            vec![],
            [2, 0],
            rect(0.0, 0.0, 400.0, 240.0),
        )
        .unwrap(),
    )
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

struct TextMetrics {
    calls: usize,
    natural: Option<[f32; 2]>,
}

impl TextMeasurer for TextMetrics {
    fn measure(&mut self, _: u64, width: f32, _: Option<f32>) -> Result<[f32; 2], Error> {
        self.calls += 1;
        Ok(self
            .natural
            .unwrap_or([width.min(60.0), (200.0 / width).ceil() * 10.0]))
    }
}

fn text_stack(shrink_width: bool, height: Option<usize>) -> Arc<Program> {
    Arc::new(
        Program::new(
            vec![
                Expression::Constant(0.0),
                Expression::Driver {
                    node: 900,
                    channel: 0,
                },
                Expression::Constant(5.0),
                Expression::Constant(30.0),
            ],
            vec![
                Node {
                    id: 1,
                    layout: Layout::Text {
                        recorded: rect(0.0, 0.0, 200.0, 10.0),
                        width: None,
                        height,
                        shrink_width,
                        max_height: None,
                        overflow: TextOverflow::Refuse,
                    },
                    children: vec![],
                },
                Node {
                    id: 2,
                    layout: Layout::Fixed {
                        recorded: rect(0.0, 15.0, 40.0, 10.0),
                    },
                    children: vec![],
                },
                Node {
                    id: 3,
                    layout: Layout::Stack {
                        axis: Axis::Vertical,
                        width: Some(1),
                        height: None,
                        gap: 2,
                    },
                    children: vec![0, 1],
                },
            ],
            vec![],
            [0, 0],
            rect(0.0, 0.0, 400.0, 240.0),
        )
        .unwrap(),
    )
}
