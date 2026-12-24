use super::super::layout::*;
use insta::assert_snapshot;
use std::collections::BTreeMap;

#[cfg(not(windows))]
fn normalize_layout_debug(s: String) -> String {
    s
}

#[cfg(windows)]
fn normalize_layout_debug(s: String) -> String {
    // On Windows, PathBuf's Debug output uses `\\` (escaped backslash).
    // Replace `\\\\` (two escaped backslashes in Debug repr) with `/`
    // so that snapshots match Unix-recorded baselines.
    s.replace("\\\\", "/")
}

#[test]
fn empty_layout() {
    let kdl_layout = "layout";
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((TiledPaneLayout::default(), vec![])),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_one_pane() {
    let kdl_layout = r#"
        layout {
            pane
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout::default()],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn singleton_stacks_keep_command_slots_when_repositioned() {
    use crate::pane_size::{Dimension, PaneGeom};

    let kdl = r#"
        layout {
            pane split_direction="vertical" {
                pane {
                    pane command="editor"
                    pane stacked=true stack_orientation="horizontal" size="30%" {
                        pane
                    }
                }
                pane stacked=true stack_orientation="vertical" size="40%" {
                    pane command="agent"
                }
            }
        }
    "#;
    let (layout, _) = Layout::from_kdl(kdl, Some("layout_file_name".into()), None, None)
        .unwrap()
        .template
        .unwrap();
    let mut space = PaneGeom {
        cols: Dimension::percent(100.0),
        rows: Dimension::percent(100.0),
        ..Default::default()
    };
    space.cols.set_inner(120);
    space.rows.set_inner(38);
    for max_panes in [None, Some(3)] {
        let mut directions = HashMap::new();
        let positioned = layout
            .position_panes_in_space(&space, max_panes, false, false, &mut directions)
            .unwrap();
        assert_eq!(positioned.len(), 3);
        assert_eq!(
            positioned.iter().map(|(p, _)| &p.run).collect::<Vec<_>>(),
            layout.extract_run_instructions().iter().collect::<Vec<_>>()
        );
        assert_eq!(
            positioned
                .iter()
                .map(|(_, g)| (g.x, g.y))
                .collect::<Vec<_>>(),
            vec![(0, 0), (72, 0), (0, 26)]
        );
        assert_eq!(directions.get(&0), Some(&StackListOrientation::Horizontal));
        assert_eq!(directions.get(&1), Some(&StackListOrientation::Vertical));
    }
}

#[test]
fn layout_with_border_styles() {
    use crate::data::{BorderStyleOverride, LineStyle};
    let kdl_layout = r#"
        layout {
            pane border_style="double" border_top="heavy" rounded_corners=true
            floating_panes {
                pane border_style="dashed"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let (tiled, floating) = layout.template.clone().unwrap();
    assert_eq!(
        tiled.children[0].border_style,
        Some(BorderStyleOverride {
            all: Some(LineStyle::Double),
            top: Some(LineStyle::Heavy),
            rounded_corners: Some(true),
            ..Default::default()
        })
    );
    assert_eq!(
        floating[0].border_style,
        Some(BorderStyleOverride {
            all: Some(LineStyle::Dashed),
            ..Default::default()
        })
    );
}

#[test]
fn layout_with_invalid_border_style() {
    let kdl_layout = r#"
        layout {
            pane border_style="squiggly"
        }
    "#;
    assert!(Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).is_err());
}

#[test]
fn layout_with_multiple_panes() {
    let kdl_layout = r#"
        layout {
            pane
            pane
            pane
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![
                    TiledPaneLayout::default(),
                    TiledPaneLayout::default(),
                    TiledPaneLayout::default(),
                ],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_nested_panes() {
    let kdl_layout = r#"
        layout {
            pane split_direction="Vertical" {
                pane
                pane
            }
            pane {
                pane
                pane
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![
                    TiledPaneLayout {
                        children_split_direction: SplitDirection::Vertical,
                        children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_floating_panes() {
    let kdl_layout = r#"
        layout {
            floating_panes {
                pane
                pane {
                    x 10
                    y "10%"
                    width 10
                    height "10%"
                }
                pane x=10 y="10%"
                pane command="htop"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout::default(),
            vec![
                FloatingPaneLayout::default(),
                FloatingPaneLayout {
                    x: Some(PercentOrFixed::Fixed(10)),
                    y: Some(PercentOrFixed::Percent(10)),
                    width: Some(PercentOrFixed::Fixed(10)),
                    height: Some(PercentOrFixed::Percent(10)),
                    ..Default::default()
                },
                FloatingPaneLayout {
                    x: Some(PercentOrFixed::Fixed(10)),
                    y: Some(PercentOrFixed::Percent(10)),
                    ..Default::default()
                },
                FloatingPaneLayout {
                    run: Some(Run::Command(RunCommand {
                        command: PathBuf::from("htop"),
                        hold_on_close: true,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            ],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_mixed_panes_and_floating_panes() {
    let kdl_layout = r#"
        layout {
            pane
            pane
            floating_panes {
                pane
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                ..Default::default()
            },
            vec![FloatingPaneLayout::default()],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_hidden_floating_panes() {
    let kdl_layout = r#"
        layout {
            tab hide_floating_panes=true {
                pane
                pane
                floating_panes {
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        tabs: vec![(
            None,
            TiledPaneLayout {
                children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                hide_floating_panes: true,
                ..Default::default()
            },
            vec![FloatingPaneLayout::default()],
        )],
        template: Some((TiledPaneLayout::default(), vec![])),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_floating_panes_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="my_cool_template" {
                x 10
                y "10%"
            }
            pane
            floating_panes {
                pane
                my_cool_template
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout::default()],
                ..Default::default()
            },
            vec![
                FloatingPaneLayout::default(),
                FloatingPaneLayout {
                    x: Some(PercentOrFixed::Fixed(10)),
                    y: Some(PercentOrFixed::Percent(10)),
                    ..Default::default()
                },
            ],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_shared_tiled_and_floating_panes_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="htop" {
                command "htop"
            }
            htop
            floating_panes {
                pane
                htop
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    run: Some(Run::Command(RunCommand {
                        command: PathBuf::from("htop"),
                        hold_on_close: true,
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![
                FloatingPaneLayout::default(),
                FloatingPaneLayout {
                    run: Some(Run::Command(RunCommand {
                        command: PathBuf::from("htop"),
                        hold_on_close: true,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            ],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_tabs_and_floating_panes() {
    let kdl_layout = r#"
        layout {
            tab {
                floating_panes {
                    pane
                }
            }
            tab {
                floating_panes {
                    pane
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_tabs() {
    let kdl_layout = r#"
        layout {
            tab
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        tabs: vec![(None, TiledPaneLayout::default(), vec![])],
        template: Some((TiledPaneLayout::default(), vec![])),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_nested_differing_tabs() {
    let kdl_layout = r#"
        layout {
            tab split_direction="Vertical" {
                pane
                pane
                pane
            }
            tab {
                pane
                pane
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        tabs: vec![
            (
                None,
                TiledPaneLayout {
                    children_split_direction: SplitDirection::Vertical,
                    children: vec![
                        TiledPaneLayout::default(),
                        TiledPaneLayout::default(),
                        TiledPaneLayout::default(),
                    ],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
            (
                None,
                TiledPaneLayout {
                    children_split_direction: SplitDirection::Horizontal,
                    children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
        ],
        template: Some((TiledPaneLayout::default(), vec![])),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_panes_in_different_mixed_split_sizes() {
    let kdl_layout = r#"
        layout {
            pane size=1;
            pane size="10%";
            pane;
            pane size=2;
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![
                    TiledPaneLayout {
                        split_size: Some(SplitSize::Fixed(1)),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        split_size: Some(SplitSize::Percent(10)),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        split_size: None,
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        split_size: Some(SplitSize::Fixed(2)),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_command_panes() {
    let kdl_layout = r#"
        layout {
            pane command="htop"
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    run: Some(Run::Command(RunCommand {
                        command: PathBuf::from("htop"),
                        hold_on_close: true,
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_command_panes_and_cwd() {
    let kdl_layout = r#"
        layout {
            pane command="htop" cwd="/path/to/my/cwd"
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    run: Some(Run::Command(RunCommand {
                        command: PathBuf::from("htop"),
                        cwd: Some(PathBuf::from("/path/to/my/cwd")),
                        hold_on_close: true,
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_command_panes_and_cwd_and_args() {
    let kdl_layout = r#"
        layout {
            pane command="htop" cwd="/path/to/my/cwd" {
                args "-h" "-v"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    run: Some(Run::Command(RunCommand {
                        command: PathBuf::from("htop"),
                        cwd: Some(PathBuf::from("/path/to/my/cwd")),
                        args: vec![String::from("-h"), String::from("-v")],
                        hold_on_close: true,
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_command_panes_and_close_on_exit() {
    let kdl_layout = r#"
        layout {
            pane command="htop" {
                close_on_exit true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_command_panes_and_start_suspended() {
    let kdl_layout = r#"
        layout {
            pane command="htop" {
                start_suspended true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_plugin_panes() {
    let kdl_layout = r#"
        layout {
            pane {
                plugin location="zellij:tab-bar"
            }
            pane {
                plugin location="file:/path/to/my/plugin.wasm"
            }
            pane {
                plugin location="zellij:status-bar" {
                    config_key_1 "config_value_1"
                    "2" true
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let mut expected_plugin_configuration = BTreeMap::new();
    expected_plugin_configuration.insert("config_key_1".to_owned(), "config_value_1".to_owned());
    expected_plugin_configuration.insert("2".to_owned(), "true".to_owned());
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            location: RunPluginLocation::Zellij(PluginTag::new("tab-bar")),
                            _allow_exec_host_cmd: false,
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            location: RunPluginLocation::File(PathBuf::from(
                                "/path/to/my/plugin.wasm",
                            )),
                            _allow_exec_host_cmd: false,
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            location: RunPluginLocation::Zellij(PluginTag::new("status-bar")),
                            _allow_exec_host_cmd: false,
                            configuration: PluginUserConfiguration(expected_plugin_configuration),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_borderless_panes() {
    let kdl_layout = r#"
        layout {
            pane borderless=true
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    borderless: Some(true),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_focused_panes() {
    let kdl_layout = r#"
        layout {
            pane focus=true
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    focus: Some(true),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_pane_names() {
    let kdl_layout = r#"
        layout {
            pane name="my awesome pane"
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![TiledPaneLayout {
                    name: Some("my awesome pane".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_tab_names() {
    let kdl_layout = r#"
        layout {
            tab name="my cool tab name 1"
            tab name="my cool tab name 2"
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        tabs: vec![
            (
                Some("my cool tab name 1".into()),
                TiledPaneLayout {
                    children: vec![],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
            (
                Some("my cool tab name 2".into()),
                TiledPaneLayout {
                    children: vec![],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
        ],
        template: Some((TiledPaneLayout::default(), vec![])),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_focused_tab() {
    let kdl_layout = r#"
        layout {
            tab
            tab focus=true
            tab
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        tabs: vec![
            (None, TiledPaneLayout::default(), vec![]),
            (None, TiledPaneLayout::default(), vec![]),
            (None, TiledPaneLayout::default(), vec![]),
        ],
        template: Some((TiledPaneLayout::default(), vec![])),
        focused_tab_index: Some(1),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_tab_templates() {
    let kdl_layout = r#"
        layout {
            tab_template name="one-above-one-below" {
                pane
                children
                pane
            }
            one-above-one-below name="my first tab" split_direction="Vertical" {
                pane
                pane
            }
            one-above-one-below name="my second tab" {
                pane
                pane
            }
            one-above-one-below
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        tabs: vec![
            (
                Some("my first tab".into()),
                TiledPaneLayout {
                    children_split_direction: SplitDirection::Horizontal,
                    children: vec![
                        TiledPaneLayout::default(),
                        TiledPaneLayout {
                            children_split_direction: SplitDirection::Vertical,
                            children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                            ..Default::default()
                        },
                        TiledPaneLayout::default(),
                    ],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
            (
                Some("my second tab".into()),
                TiledPaneLayout {
                    children_split_direction: SplitDirection::Horizontal,
                    children: vec![
                        TiledPaneLayout::default(),
                        TiledPaneLayout {
                            children_split_direction: SplitDirection::Horizontal,
                            children: vec![TiledPaneLayout::default(), TiledPaneLayout::default()],
                            ..Default::default()
                        },
                        TiledPaneLayout::default(),
                    ],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
            (
                None,
                TiledPaneLayout {
                    children_split_direction: SplitDirection::Horizontal,
                    children: vec![
                        TiledPaneLayout::default(),
                        TiledPaneLayout::default(),
                        TiledPaneLayout::default(),
                    ],
                    ..Default::default()
                },
                vec![], // floating panes
            ),
        ],
        template: Some((TiledPaneLayout::default(), vec![])),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[test]
fn layout_with_default_tab_template() {
    let kdl_layout = r#"
        layout {
            default_tab_template {
                pane
                children
                pane
            }
            tab name="my first tab" split_direction="Vertical" {
                pane
                pane
            }
            tab name="my second tab" {
                pane
                pane
            }
            tab
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_new_tab_template() {
    let kdl_layout = r#"
        layout {
            new_tab_template {
                pane split_direction="vertical" {
                    pane
                    pane
                }
            }
            tab name="my first tab" split_direction="Vertical" {
                pane
                pane
            }
            tab name="my second tab" {
                pane
                pane
            }
            tab
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_pane_templates() {
    let kdl_layout = r#"
        layout {
            pane_template name="left-and-right" split_direction="Vertical" {
                pane
                children
                pane
            }
            left-and-right {
                pane
            }
            left-and-right {
                pane
                pane
            }
            left-and-right split_direction="Vertical" {
                pane
                pane
            }
            left-and-right
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_tab_and_pane_templates() {
    let kdl_layout = r#"
        layout {
            tab_template name="left-right-and-htop" {
                left-and-right {
                    pane command="htop"
                }
            }
            pane_template name="left-and-right" split_direction="Vertical" {
                pane
                children
                pane
            }
            left-right-and-htop
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_nested_pane_templates() {
    let kdl_layout = r#"
        layout {
            pane_template name="left-and-right" split_direction="Vertical" {
                pane
                children
                up-and-down
                pane
            }
            pane_template name="up-and-down" split_direction="Horizontal" {
                pane
                pane
            }
            left-and-right
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_nested_branched_pane_templates() {
    let kdl_layout = r#"
        layout {
            pane_template name="left-and-right" split_direction="Vertical" {
                pane
                children
                up-and-down
                three-horizontal-panes
            }
            pane_template name="three-horizontal-panes" split_direction="Horizontal" {
                pane
                pane
                pane
            }
            pane_template name="up-and-down" split_direction="Horizontal" {
                pane
                pane
            }
            left-and-right
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn circular_dependency_pane_templates_error() {
    let kdl_layout = r#"
        layout {
            pane_template name="one" split_direction="Vertical" {
                pane
                children
                two
            }
            pane_template name="two" split_direction="Horizontal" {
                pane
                three
                pane
            }
            pane_template name="three" split_direction="Horizontal" {
                one
            }
            one
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "circular dependency detected");
}

#[test]
fn children_not_as_first_child_of_tab_template() {
    let kdl_layout = r#"
        layout {
            tab_template name="horizontal-with-vertical-top" {
                pane split_direction="Vertical" {
                    pane
                    children
                }
                pane
            }
            horizontal-with-vertical-top name="my tab" {
                pane
                pane
            }
            horizontal-with-vertical-top
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn error_on_more_than_one_children_block_in_tab_template() {
    let kdl_layout = r#"
        layout {
            tab_template name="horizontal-with-vertical-top" {
                pane split_direction="Vertical" {
                    pane
                    children
                }
                children
                pane
            }
            horizontal-with-vertical-top name="my tab" {
                pane
                pane
            }
            horizontal-with-vertical-top
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(
        layout.is_err(),
        "error provided for more than one children block"
    );
}

#[test]
fn children_not_as_first_child_of_pane_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="horizontal-with-vertical-top" {
                pane split_direction="Vertical" {
                    pane
                    children
                }
                pane
            }
            horizontal-with-vertical-top name="my pane" {
                pane
                pane
            }
            horizontal-with-vertical-top
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn error_on_more_than_one_children_block_in_pane_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="horizontal-with-vertical-top" {
                pane split_direction="Vertical" {
                    pane
                    children
                }
                children
                pane
            }
            horizontal-with-vertical-top name="my tab" {
                pane
                pane
            }
            horizontal-with-vertical-top
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(
        layout.is_err(),
        "error provided for more than one children block"
    );
}

#[test]
fn combined_tab_and_pane_template_both_with_children() {
    let kdl_layout = r#"
        layout {
            tab_template name="horizontal-with-vertical-top" {
                vertical-sandwich {
                    pane name="middle"
                }
                children
            }
            pane_template name="vertical-sandwich" split_direction="Vertical" {
                pane
                children
                pane
            }
            horizontal-with-vertical-top name="my tab" {
                pane
                pane
            }
            horizontal-with-vertical-top
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn layout_with_pane_excluded_from_sync() {
    let kdl_layout = r#"
        layout {
            pane exclude_from_sync=true
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn cannot_define_tab_template_name_with_space() {
    let kdl_layout = r#"
        layout {
            tab_template name="with space" {
                pane
                children
                pane
            }
            pane
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn cannot_define_pane_template_name_with_space() {
    let kdl_layout = r#"
        layout {
            pane_template name="with space" {
                pane
                children
                pane
            }
            pane
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn cannot_define_panes_and_tabs_on_same_level() {
    let kdl_layout = r#"
        layout {
            pane
            tab {
                pane
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(
        layout.is_err(),
        "error provided for tab and pane on the same level"
    );
}

#[test]
fn cannot_define_tab_template_names_as_keywords() {
    let keywords = vec![
        "pane",
        "layout",
        "pane_template",
        "tab_template",
        "default_tab_template",
        "command",
        "plugin",
        "children",
        "tab",
    ];
    for keyword in keywords {
        let kdl_layout = format!(
            "
            layout {{
                tab_template name=\"{}\" {{
                    pane
                    children
                    pane
                }}
                pane
            }}
        ",
            keyword
        );
        let layout = Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None);
        assert!(
            layout.is_err(),
            "{}",
            format!(
                "error provided for tab template name with keyword: {}",
                keyword
            )
        );
    }
}

#[test]
fn cannot_define_pane_template_names_as_keywords() {
    let keywords = vec![
        "pane",
        "layout",
        "pane_template",
        "tab_template",
        "command",
        "plugin",
        "children",
        "tab",
    ];
    for keyword in keywords {
        let kdl_layout = format!(
            "
            layout {{
                pane_template name=\"{}\" {{
                    pane
                    children
                    pane
                }}
                pane
            }}
        ",
            keyword
        );
        let layout = Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None);
        assert!(
            layout.is_err(),
            "{}",
            format!(
                "error provided for pane template name with keyword: {}",
                keyword
            )
        );
    }
}

#[test]
fn error_on_multiple_layout_nodes_in_file() {
    let kdl_layout = format!(
        "
        layout
        layout
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_unknown_layout_node() {
    let kdl_layout = format!(
        "
        layout {{
            pane
            i_am_not_a_proper_node
            pane
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_unknown_layout_pane_property() {
    let kdl_layout = format!(
        "
        layout {{
            pane spit_size=1
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_unknown_layout_pane_template_property() {
    let kdl_layout = format!(
        "
        layout {{
            pane_template name=\"my_cool_template\" spit_size=1
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_unknown_layout_tab_property() {
    let kdl_layout = format!(
        "
        layout {{
            tab spit_size=1
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_unknown_layout_tab_template_property() {
    let kdl_layout = format!(
        "
        layout {{
            tab_template name=\"my_cool_template\" spit_size=1
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_pane_templates_without_a_name() {
    let kdl_layout = format!(
        "
        layout {{
            pane_template {{
                pane
                children
                pane
            }}
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_tab_templates_without_a_name() {
    let kdl_layout = format!(
        "
        layout {{
            tab_template {{
                pane
                children
                pane
            }}
        }}
    "
    );
    let layout_error =
        Layout::from_kdl(&kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn error_on_more_than_one_focused_tab() {
    let kdl_layout = r#"
        layout {
            tab focus=true
            tab focus=true
            tab
        }
    "#;
    let layout_error =
        Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
    assert_snapshot!(normalize_layout_debug(format!("{:?}", layout_error)));
}

#[test]
fn args_override_args_in_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="tail" {
                command "tail"
                args "-f" "/tmp/foo"
            }
            tail
            tail {
                args "-f" "/tmp/bar"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn close_on_exit_overrides_close_on_exit_in_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="tail" {
                command "tail"
                close_on_exit false
            }
            tail
            tail {
                close_on_exit true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn args_added_to_args_in_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="tail" {
                command "tail"
            }
            tail
            tail {
                args "-f" "/tmp/bar"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn close_on_exit_added_to_close_on_exit_in_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="tail" {
                command "tail"
            }
            tail
            tail {
                close_on_exit true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn cwd_override_cwd_in_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="tail" {
                command "tail"
                cwd "/tmp"
            }
            tail
            tail {
                cwd "/"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn cwd_added_to_cwd_in_template() {
    let kdl_layout = r#"
        layout {
            pane_template name="tail" {
                command "tail"
            }
            tail
            tail {
                cwd "/home"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn error_on_mixed_command_and_child_panes() {
    let kdl_layout = r#"
        layout {
            pane command="tail" {
                pane
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided");
}

#[test]
fn error_on_mixed_cwd_and_child_panes() {
    let kdl_layout = r#"
        layout {
            pane cwd="/tmp" {
                pane
                pane
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided");
}

#[test]
fn error_on_bare_args_without_command() {
    let kdl_layout = r#"
        layout {
            pane {
                args "-f"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided");
}

#[test]
fn error_on_bare_close_on_exit_without_command() {
    let kdl_layout = r#"
        layout {
            pane {
                close_on_exit true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided");
}

#[test]
fn error_on_bare_args_in_template_without_command() {
    let kdl_layout = r#"
        layout {
            pane_template name="my_template"
            my_template {
                args "--help"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided");
}

#[test]
fn error_on_bare_close_on_exit_in_template_without_command() {
    let kdl_layout = r#"
        layout {
            pane_template name="my_template"
            my_template {
                close_on_exit true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided");
}

#[test]
fn pane_template_command_with_cwd_overriden_by_its_consumers_command_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                command "tail"
                cwd "bar"
            }
            tail command="pwd" {
                cwd "foo"
            }
            // pane should have /tmp/foo and not /tmp/bar as cwd
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_command_with_cwd_remains_when_its_consumer_command_does_not_have_a_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                command "tail"
                cwd "bar"
            }
            tail command="pwd"
            // pane should have /tmp/bar as its cwd with the pwd command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_command_without_cwd_is_overriden_by_its_consumers_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                command "tail"
            }
            tail command="pwd" {
                cwd "bar"
            }
            // pane should have /tmp/bar as its cwd with the pwd command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_command_with_cwd_is_overriden_by_its_consumers_bare_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                command "tail"
                cwd "foo"
            }
            tail {
                cwd "bar"
            }
            // pane should have /tmp/bar as its cwd with the tail command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_command_without_cwd_receives_its_consumers_bare_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                command "tail"
            }
            tail {
                cwd "bar"
            }
            // pane should have /tmp/bar as its cwd with the tail command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_with_bare_cwd_overriden_by_its_consumers_bare_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                cwd "foo"
            }
            tail {
                cwd "bar"
            }
            // pane should have /tmp/foo without a command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_with_bare_propagated_to_its_consumer_command_without_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                cwd "foo"
            }
            tail command="tail"
            // pane should have /tmp/foo with the tail command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_with_bare_propagated_to_its_consumer_command_with_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                cwd "foo"
            }
            tail command="tail" {
                cwd "bar"
            }
            // pane should have /tmp/bar with the tail command
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_with_bare_propagated_to_its_consumer_edit() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" {
                cwd "foo"
            }
            tail edit="bar"
            // pane should have /tmp/foo/bar with the edit file variant
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn pane_template_with_command_propagated_to_its_consumer_edit() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="tail" command="not-vim" {
                cwd "foo"
            }
            tail edit="bar"
            // pane should have /tmp/foo/bar with the edit file variant
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_given_to_panes_without_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane
            pane command="tail"
            // both should have the /tmp cwd
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_prepended_to_panes_with_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane cwd="foo" // should be /tmp/foo
            pane command="tail" cwd="/home/foo" // should be /home/foo because its an absolute path
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_passed_from_layout_constructor() {
    // this is used by the new-tab cli action with --cwd
    let kdl_layout = r#"
        layout {
            pane
            pane command="tail"
            // both should have the /tmp cwd
        }
    "#;
    let layout = Layout::from_kdl(
        kdl_layout,
        Some("layout_file_name".into()),
        None,
        Some(PathBuf::from("/tmp")),
    )
    .unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_passed_from_layout_constructor_overrides_global_cwd_in_layout_file() {
    // this is used by the new-tab cli action with --cwd
    let kdl_layout = r#"
        layout {
            cwd "/home"
            pane
            pane command="tail"
            // both should have the /tmp cwd
        }
    "#;
    let layout = Layout::from_kdl(
        kdl_layout,
        Some("layout_file_name".into()),
        None,
        Some(PathBuf::from("/tmp")),
    )
    .unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_with_tab_cwd_given_to_panes_without_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            tab cwd="./foo" {
                pane
                pane command="tail"
            }
            // both should have the /tmp/foo cwd
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn tab_cwd_given_to_panes_without_cwd() {
    let kdl_layout = r#"
        layout {
            tab cwd="/tmp" {
                pane
                pane command="tail"
            }
            // both should have the /tmp cwd
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn tab_cwd_prepended_to_panes_with_cwd() {
    let kdl_layout = r#"
        layout {
            tab cwd="/tmp" {
                pane cwd="./foo"
                pane command="tail" cwd="./foo"
            }
            // both should have the /tmp/foo cwd
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_and_tab_cwd_prepended_to_panes_with_and_without_cwd() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            tab cwd="./foo" {
                pane // should have /tmp/foo
                pane command="tail" cwd="./bar" // should have /tmp/foo/bar
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_and_tab_cwd_prepended_to_panes_with_and_without_cwd_in_pane_templates() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            pane_template name="my_pane_template" {
                pane // should have /tmp/foo
                pane command="tail" cwd="./bar" // should have /tmp/foo/bar
                children
            }
            tab cwd="./foo" {
                my_pane_template {
                    pane // should have /tmp/foo
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn global_cwd_and_tab_cwd_prepended_to_panes_with_and_without_cwd_in_tab_templates() {
    let kdl_layout = r#"
        layout {
            cwd "/tmp"
            tab_template name="my_tab_template" {
                pane // should have /tmp/foo
                pane command="tail" cwd="./bar" // should have /tmp/foo/bar
                children
            }
            my_tab_template cwd="./foo" {
                pane // should have /tmp/foo
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn can_load_swap_layouts_from_a_different_file() {
    let kdl_layout = r#"
        layout {
            // here we define a tab_template in the main layout and later make sure we can sue it
            // in the swap layouts
            tab_template name="ui" {
               pane size=1 borderless=true {
                   plugin location="zellij:tab-bar"
               }
               children
               pane size=2 borderless=true {
                   plugin location="zellij:status-bar"
               }
            }
            pane
        }
    "#;
    let kdl_swap_layout = r#"
        swap_tiled_layout name="vertical" {
            ui max_panes=5 {
                pane split_direction="vertical" {
                    pane
                    pane { children; }
                }
            }
            ui max_panes=8 {
                pane split_direction="vertical" {
                    pane { children; }
                    pane { pane; pane; pane; pane; }
                }
            }
            ui max_panes=12 {
                pane split_direction="vertical" {
                    pane { children; }
                    pane { pane; pane; pane; pane; }
                    pane { pane; pane; pane; pane; }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(
        kdl_layout,
        Some("layout_file_name".into()),
        Some(("swap_layout_file_name".into(), kdl_swap_layout)),
        None,
    )
    .unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn can_define_stacked_children_for_pane_node() {
    let kdl_layout = r#"
        layout {
           pane stacked=true {
               pane
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn can_define_stacked_children_for_pane_template() {
    let kdl_layout = r#"
        layout {
           pane_template name="stack" stacked=true {
               children
           }
           stack {
               pane
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn can_define_a_stack_with_an_expanded_pane() {
    let kdl_layout = r#"
        layout {
           pane stacked=true {
               pane
               pane expanded=true
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{:#?}", layout)));
}

#[test]
fn cannot_define_a_stack_orientation_for_a_non_stacked_pane() {
    let kdl_layout = r#"
        layout {
           pane stack_orientation="horizontal" {
               pane
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err());
}

#[test]
fn cannot_define_a_stack_orientation_for_a_non_stacked_template() {
    for kdl_layout in [
        r#"layout {
            pane_template name="plain" stack_orientation="horizontal" {
                children
            }
            plain {
                pane
                pane
            }
        }"#,
        r#"layout {
            pane_template name="plain" {
                children
            }
            plain stack_orientation="horizontal" {
                pane
                pane
            }
        }"#,
        r#"layout {
            pane_template name="stack" stacked=true stack_orientation="horizontal" {
                children
            }
            stack stacked=false {
                pane
                pane
            }
        }"#,
    ] {
        let error =
            Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap_err();
        assert!(
            format!("{error:?}").contains("stack_orientation can only be set on a stacked pane"),
            "{kdl_layout}: {error:?}"
        );
    }
}

#[test]
fn cannot_define_an_invalid_stack_orientation() {
    let kdl_layout = r#"
        layout {
           pane stacked=true stack_orientation="diagonal" {
               pane
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err());
}

#[test]
fn cannot_define_stacked_panes_for_bare_node() {
    let kdl_layout = r#"
        layout {
           pane stacked=true
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn cannot_define_an_expanded_pane_outside_of_a_stack() {
    let kdl_layout = r#"
        layout {
            pane {
                pane
                pane expanded=true
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn cannot_define_stacked_panes_with_vertical_split_direction() {
    let kdl_layout = r#"
        layout {
           pane stacked=true split_direction="vertical" {
               pane
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn cannot_define_stacked_panes_with_grandchildren() {
    let kdl_layout = r#"
        layout {
           pane stacked=true {
               pane {
                   pane
                   pane
               }
               pane
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn cannot_define_stacked_panes_with_grandchildren_in_pane_template() {
    let kdl_layout = r#"
        layout {
           pane_template name="stack" stacked=true {
               children
           }
           stack {
               pane
               pane {
                   pane
                   pane
               }
           }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "error provided for tab name with space");
}

#[test]
fn run_plugin_location_parsing() {
    let kdl_layout = r#"
        layout {
            pane {
                plugin location="zellij:tab-bar"
            }
            pane {
                plugin location="file:/path/to/my/plugin.wasm"
            }
            pane {
                plugin location="file:plugin.wasm"
            }
            pane {
                plugin location="file:relative/with space/plugin.wasm"
            }
            pane {
                plugin location="file:///absolute/with space/plugin.wasm"
            }
            pane {
                plugin location="file:c:/absolute/windows/plugin.wasm"
            }
            pane {
                plugin location="filepicker"
            }
            pane {
                plugin location="https://example.com/plugin.wasm"
            }
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();
    let expected_layout = Layout {
        template: Some((
            TiledPaneLayout {
                children: vec![
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::Zellij(PluginTag::new("tab-bar")),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::File(PathBuf::from(
                                "/path/to/my/plugin.wasm",
                            )),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::File(PathBuf::from("plugin.wasm")),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::File(PathBuf::from(
                                "relative/with space/plugin.wasm",
                            )),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::File(PathBuf::from(
                                "/absolute/with space/plugin.wasm",
                            )),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::File(PathBuf::from(
                                "c:/absolute/windows/plugin.wasm",
                            )),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::Alias(PluginAlias {
                            name: "filepicker".to_owned(),
                            configuration: Some(PluginUserConfiguration::default()),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                    TiledPaneLayout {
                        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
                            _allow_exec_host_cmd: false,
                            location: RunPluginLocation::Remote(String::from(
                                "https://example.com/plugin.wasm",
                            )),
                            configuration: Default::default(),
                            ..Default::default()
                        }))),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            vec![],
        )),
        ..Default::default()
    };
    assert_eq!(layout, expected_layout);
}

#[cfg(unix)]
#[test]
fn env_var_expansion() {
    let raw_layout = r#"
        layout {
            // cwd tests + composition
            cwd "$TEST_GLOBAL_CWD"
            pane cwd="relative"  // -> /abs/path/relative
            pane cwd="/another/abs"  // -> /another/abs
            pane cwd="$TEST_LOCAL_CWD"  // -> /another/abs
            pane cwd="$TEST_RELATIVE"  // -> /abs/path/relative
            pane command="ls" cwd="$TEST_ABSOLUTE"  // -> /somewhere
            pane edit="file.rs" cwd="$TEST_ABSOLUTE"  // -> /somewhere/file.rs
            pane edit="file.rs" cwd="~/backup"  // -> /home/aram/backup/file.rs

            // other paths
            pane command="~/backup/executable"  // -> /home/aram/backup/executable
            pane edit="~/backup/foo.txt"  // -> /home/aram/backup/foo.txt
        }
    "#;
    let env_vars = [
        ("TEST_GLOBAL_CWD", "/abs/path"),
        ("TEST_LOCAL_CWD", "/another/abs"),
        ("TEST_RELATIVE", "relative"),
        ("TEST_ABSOLUTE", "/somewhere"),
        ("HOME", "/home/aram"),
    ];
    let mut old_vars = Vec::new();
    // set environment variables for test, keeping track of existing values.
    for (key, value) in env_vars {
        old_vars.push((key, std::env::var(key).ok()));
        std::env::set_var(key, value);
    }
    let layout = Layout::from_kdl(raw_layout, Some("layout_file_name".into()), None, None);
    // restore environment.
    for (key, opt) in old_vars {
        match opt {
            Some(value) => std::env::set_var(key, &value),
            None => std::env::remove_var(key),
        }
    }
    let layout = layout.unwrap();
    assert_snapshot!(normalize_layout_debug(format!("{layout:#?}")));
}

#[test]
fn env_var_missing() {
    std::env::remove_var("SOME_UNIQUE_VALUE");
    let kdl_layout = r#"
        layout {
            cwd "$SOME_UNIQUE_VALUE"
            pane cwd="relative"
        }
    "#;
    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);
    assert!(layout.is_err(), "invalid env var lookup should fail");
}

#[test]
fn layout_node_with_tab_name() {
    let kdl_layout = r#"
        layout name="my-layout" {
            pane
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();

    assert_eq!(layout.tabs.len(), 1);
    assert_eq!(layout.tabs[0].0, Some("my-layout".to_string()));
}

#[test]
fn layout_node_with_split_direction() {
    let kdl_layout = r#"
        layout split_direction="vertical" {
            pane
            pane
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();

    assert_eq!(
        layout.tabs[0].1.children_split_direction,
        SplitDirection::Vertical
    );
}

#[test]
fn layout_node_with_hide_floating_panes() {
    let kdl_layout = r#"
        layout hide_floating_panes=true {
            pane
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();

    assert_eq!(layout.tabs[0].1.hide_floating_panes, true);
}

#[test]
fn layout_node_with_cwd() {
    let kdl_layout = r#"
        layout cwd="/tmp" {
            pane
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();

    // Verify cwd was applied - check the first pane's run property
    assert!(layout.tabs.len() > 0);
    // The cwd should be propagated to children
    if let Some(Run::Cwd(path)) = &layout.tabs[0].1.children[0].run {
        assert_eq!(path.to_str(), Some("/tmp"));
    } else {
        panic!("Expected cwd to be set on pane");
    }
}

#[test]
fn layout_node_with_multiple_tab_properties() {
    let kdl_layout = r#"
        layout name="test" split_direction="vertical" hide_floating_panes=true {
            pane
            pane
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();

    assert_eq!(layout.tabs[0].0, Some("test".to_string()));
    assert_eq!(
        layout.tabs[0].1.children_split_direction,
        SplitDirection::Vertical
    );
    assert_eq!(layout.tabs[0].1.hide_floating_panes, true);
}

#[test]
fn layout_node_with_name_and_explicit_tabs_errors() {
    let kdl_layout = r#"
        layout name="test" {
            tab {
                pane
            }
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);

    assert!(layout.is_err());
    let error_message = format!("{:?}", layout.unwrap_err());
    assert!(error_message.contains(
        "name' property on the layout node is treated as a tab name and cannot be used when there are explicit tab nodes"
    ));
}

#[test]
fn layout_node_with_split_direction_and_explicit_tabs_errors() {
    let kdl_layout = r#"
        layout split_direction="vertical" {
            tab {
                pane
            }
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);

    assert!(layout.is_err());
    let error_message = format!("{:?}", layout.unwrap_err());
    assert!(error_message.contains(
        "split_direction' property on the layout node is treated as a tab property and cannot be used when there are explicit tab nodes"
    ));
}

#[test]
fn layout_node_with_hide_floating_panes_and_explicit_tabs_errors() {
    let kdl_layout = r#"
        layout hide_floating_panes=true {
            tab {
                pane
            }
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None);

    assert!(layout.is_err());
    let error_message = format!("{:?}", layout.unwrap_err());
    assert!(error_message.contains(
        "hide_floating_panes' property on the layout node is treated as a tab property and cannot be used when there are explicit tab nodes"
    ));
}

#[test]
fn layout_node_with_name_and_only_floating_panes() {
    let kdl_layout = r#"
        layout name="floating-only" {
            floating_panes {
                pane
            }
        }
    "#;

    let layout = Layout::from_kdl(kdl_layout, Some("layout_file_name".into()), None, None).unwrap();

    // Verify the tab name was applied
    assert_eq!(layout.tabs.len(), 1);
    assert_eq!(layout.tabs[0].0, Some("floating-only".to_string()));
}

#[test]
fn floating_pane_coordinates_allows_zero_percent_for_x_y() {
    use crate::data::FloatingPaneCoordinates;
    use crate::input::layout::PercentOrFixed;

    let coords = FloatingPaneCoordinates::new(
        Some("0%".to_string()),
        Some("0%".to_string()),
        Some("50%".to_string()),
        Some("50%".to_string()),
        None,
        Some(false),
    );

    assert!(coords.is_some());
    let coords = coords.unwrap();
    assert_eq!(coords.x, Some(PercentOrFixed::Percent(0)));
    assert_eq!(coords.y, Some(PercentOrFixed::Percent(0)));
    assert_eq!(coords.width, Some(PercentOrFixed::Percent(50)));
    assert_eq!(coords.height, Some(PercentOrFixed::Percent(50)));
}

#[test]
fn floating_pane_coordinates_rejects_zero_percent_for_width() {
    use crate::data::FloatingPaneCoordinates;
    use crate::input::layout::PercentOrFixed;

    let coords = FloatingPaneCoordinates::new(
        Some("10%".to_string()),
        Some("10%".to_string()),
        Some("0%".to_string()),
        Some("50%".to_string()),
        None,
        Some(false),
    );

    // Should have coords but width will be None due to rejection
    assert!(coords.is_some());
    let coords = coords.unwrap();
    assert!(coords.width.is_none());
    assert_eq!(coords.height, Some(PercentOrFixed::Percent(50)));
}

#[test]
fn floating_pane_coordinates_rejects_zero_percent_for_height() {
    use crate::data::FloatingPaneCoordinates;
    use crate::input::layout::PercentOrFixed;

    let coords = FloatingPaneCoordinates::new(
        Some("10%".to_string()),
        Some("10%".to_string()),
        Some("50%".to_string()),
        Some("0%".to_string()),
        None,
        Some(false),
    );

    // Should have coords but height will be None due to rejection
    assert!(coords.is_some());
    let coords = coords.unwrap();
    assert_eq!(coords.width, Some(PercentOrFixed::Percent(50)));
    assert!(coords.height.is_none());
}

#[test]
fn floating_pane_coordinates_static_zero_works() {
    use crate::data::FloatingPaneCoordinates;
    use crate::input::layout::PercentOrFixed;

    let coords = FloatingPaneCoordinates::new(
        Some("0".to_string()),
        Some("0".to_string()),
        Some("100".to_string()),
        Some("100".to_string()),
        None,
        Some(false),
    );

    assert!(coords.is_some());
    let coords = coords.unwrap();
    assert_eq!(coords.x, Some(PercentOrFixed::Fixed(0)));
    assert_eq!(coords.y, Some(PercentOrFixed::Fixed(0)));
    assert_eq!(coords.width, Some(PercentOrFixed::Fixed(100)));
    assert_eq!(coords.height, Some(PercentOrFixed::Fixed(100)));
}

#[test]
fn floating_pane_coordinates_one_percent_works() {
    use crate::data::FloatingPaneCoordinates;
    use crate::input::layout::PercentOrFixed;

    let coords = FloatingPaneCoordinates::new(
        Some("1%".to_string()),
        Some("1%".to_string()),
        Some("50%".to_string()),
        Some("50%".to_string()),
        None,
        Some(false),
    );

    assert!(coords.is_some());
    let coords = coords.unwrap();
    assert_eq!(coords.x, Some(PercentOrFixed::Percent(1)));
    assert_eq!(coords.y, Some(PercentOrFixed::Percent(1)));
    assert_eq!(coords.width, Some(PercentOrFixed::Percent(50)));
    assert_eq!(coords.height, Some(PercentOrFixed::Percent(50)));
}

#[test]
fn tiled_pane_still_rejects_zero_percent() {
    use crate::input::layout::SplitSize;
    use std::str::FromStr;

    // Verify SplitSize::from_str still rejects 0%
    let result = SplitSize::from_str("0%");
    assert!(result.is_err());

    // But 1% should work
    let result = SplitSize::from_str("1%");
    assert!(result.is_ok());
}

fn plugin_alias_with_configuration(name: &str, configuration: &[(&str, &str)]) -> RunPluginOrAlias {
    let configuration: BTreeMap<String, String> = configuration
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    RunPluginOrAlias::Alias(PluginAlias::new(name, &Some(configuration), None))
}

fn running_plugin_alias(name: &str, configuration: &[(&str, &str)]) -> Option<Run> {
    Some(Run::Plugin(plugin_alias_with_configuration(
        name,
        configuration,
    )))
}

#[test]
fn plugin_alias_with_configuration_is_equivalent_to_running_alias_with_caller_cwd() {
    let requested = plugin_alias_with_configuration("session-manager", &[("ignore_case", "true")]);
    let running = running_plugin_alias(
        "session-manager",
        &[("ignore_case", "true"), ("caller_cwd", "/some/folder")],
    );
    assert!(requested.is_equivalent_to_run(&running));
}

#[test]
fn plugin_alias_with_different_configuration_is_not_equivalent_to_running_alias() {
    let requested = plugin_alias_with_configuration("session-manager", &[("ignore_case", "true")]);
    let running = running_plugin_alias(
        "session-manager",
        &[("ignore_case", "false"), ("caller_cwd", "/some/folder")],
    );
    assert!(!requested.is_equivalent_to_run(&running));
}

#[test]
fn plugin_alias_without_configuration_is_equivalent_to_running_alias_with_only_caller_cwd() {
    let requested = RunPluginOrAlias::Alias(PluginAlias::new("session-manager", &None, None));
    let running = running_plugin_alias("session-manager", &[("caller_cwd", "/some/folder")]);
    assert!(requested.is_equivalent_to_run(&running));
}

#[test]
fn plugin_alias_with_its_own_caller_cwd_is_equivalent_to_running_alias_with_another_caller_cwd() {
    let requested = plugin_alias_with_configuration(
        "filepicker",
        &[("ignore_case", "true"), ("caller_cwd", "/first/folder")],
    );
    let running = running_plugin_alias(
        "filepicker",
        &[("ignore_case", "true"), ("caller_cwd", "/second/folder")],
    );
    assert!(requested.is_equivalent_to_run(&running));
}

#[test]
fn plugin_aliases_with_different_names_are_not_equivalent() {
    let requested = plugin_alias_with_configuration("session-manager", &[("ignore_case", "true")]);
    let running = running_plugin_alias(
        "filepicker",
        &[("ignore_case", "true"), ("caller_cwd", "/some/folder")],
    );
    assert!(!requested.is_equivalent_to_run(&running));
}

fn position_kdl(
    kdl: &str,
    cols: usize,
    rows: usize,
) -> Result<Vec<crate::pane_size::PaneGeom>, &'static str> {
    use crate::pane_size::{Dimension, PaneGeom};

    let (layout, _) = Layout::from_kdl(kdl, Some("test.kdl".into()), None, None)
        .unwrap()
        .template
        .unwrap();
    let mut space = PaneGeom {
        cols: Dimension::percent(100.0),
        rows: Dimension::percent(100.0),
        ..Default::default()
    };
    space.cols.set_inner(cols);
    space.rows.set_inner(rows);

    let mut geoms: Vec<PaneGeom> = layout
        .position_panes_in_space(&space, None, false, false, &mut HashMap::new())?
        .into_iter()
        .map(|(_, g)| g)
        .collect();
    geoms.sort_by_key(|g| (g.y, g.x));
    Ok(geoms)
}

#[test]
fn nested_percentage_splits_scale_relative_to_parent() {
    let geoms = position_kdl(
        r#"
        layout {
            pane split_direction="vertical" {
                pane size="30%"
                pane size="70%" {
                    pane size="50%" split_direction="vertical" {
                        pane size="50%"
                        pane size="50%"
                    }
                    pane size="50%"
                }
            }
        }
        "#,
        100,
        40,
    )
    .unwrap();

    let summary: Vec<_> = geoms
        .iter()
        .map(|g| {
            (
                g.x,
                g.y,
                g.cols.as_usize(),
                g.cols.as_percent(),
                g.rows.as_usize(),
                g.rows.as_percent(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (0, 0, 30, Some(30.0), 40, Some(100.0)),
            (30, 0, 35, Some(35.0), 20, Some(50.0)),
            (65, 0, 35, Some(35.0), 20, Some(50.0)),
            (30, 20, 70, Some(70.0), 20, Some(50.0)),
        ]
    );
}

#[test]
fn nested_percentage_splits_with_implicit_siblings_and_fixed_bars() {
    let geoms = position_kdl(
        r#"
        layout {
            pane size=1
            pane split_direction="vertical" {
                pane size="30%"
                pane size="70%" {
                    pane size="50%" split_direction="vertical" {
                        pane size="80%"
                        pane
                    }
                    pane
                }
            }
            pane size=2
        }
        "#,
        100,
        40,
    )
    .unwrap();

    // Top row of main area (y=1): 30%, 80% of 70% (56%), remaining 20% of 70% (14%)
    let top_row: Vec<_> = geoms
        .iter()
        .filter(|g| g.y == 1)
        .map(|g| (g.cols.as_usize(), g.cols.as_percent()))
        .collect();
    assert_eq!(
        top_row,
        vec![(30, Some(30.0)), (56, Some(56.0)), (14, Some(14.0))]
    );

    // 37 flexible rows split 50%/50% -> 18 and 19 (not skewed by outer fixed bars)
    let top_center = geoms.iter().find(|g| g.y == 1 && g.x == 30).unwrap();
    let bottom_right = geoms.iter().find(|g| g.y == 19 && g.x == 30).unwrap();
    assert_eq!(
        (
            top_center.rows.as_usize(),
            top_center.rows.as_percent(),
            bottom_right.rows.as_usize(),
            bottom_right.rows.as_percent(),
        ),
        (18, Some(50.0), 19, Some(50.0))
    );
}

#[test]
fn explicit_percentages_not_summing_to_100_normalize_without_implicit_siblings() {
    // 57% + 42% = 99% (session serialization integer truncation) inside 70%
    let geoms = position_kdl(
        r#"
        layout {
            pane split_direction="vertical" {
                pane size="30%"
                pane size="70%" {
                    pane size="50%" split_direction="vertical" {
                        pane size="57%"
                        pane size="42%"
                    }
                    pane size="50%"
                }
            }
        }
        "#,
        100,
        40,
    )
    .unwrap();
    let top_row: Vec<_> = geoms.iter().filter(|g| g.y == 0).collect();
    assert_eq!(top_row[0].cols.as_percent(), Some(30.0));
    assert!((top_row[1].cols.as_percent().unwrap() - 70.0 * 57.0 / 99.0).abs() < 1e-9);
    assert!((top_row[2].cols.as_percent().unwrap() - 70.0 * 42.0 / 99.0).abs() < 1e-9);
    assert_eq!(
        top_row
            .iter()
            .map(|g| g.cols.as_usize())
            .collect::<Vec<_>>(),
        vec![30, 40, 30]
    );

    // >100% explicit siblings without an implicit pane also normalize proportionally
    let over = position_kdl(
        r#"layout { pane split_direction="vertical" { pane size="60%"; pane size="60%"; }; }"#,
        100,
        40,
    )
    .unwrap();
    assert_eq!(
        over.iter()
            .map(|g| (g.cols.as_usize(), g.cols.as_percent()))
            .collect::<Vec<_>>(),
        vec![(50, Some(50.0)), (50, Some(50.0))]
    );
}

#[test]
fn invalid_split_sizes_return_error_without_panicking() {
    use crate::pane_size::{Dimension, PaneGeom};

    let invalid_kdls = [
        // Explicit percentages filling or exceeding 100% alongside an implicit pane
        r#"layout { pane split_direction="vertical" { pane size="30%"; pane size="70%"; pane; }; }"#,
        r#"layout { pane split_direction="vertical" { pane size="60%"; pane size="60%"; pane; }; }"#,
        // Flexible or stacked children along the same axis as a fixed-size parent
        r#"layout { pane size=20 { pane; pane; }; pane; }"#,
        r#"layout { pane size=20 { pane size="50%"; pane size="50%"; }; pane; }"#,
        r#"layout { pane size=20 stacked=true { pane; pane; }; pane; }"#,
    ];
    for kdl in invalid_kdls {
        // 101 cols so rounding extra space would otherwise give a 0% implicit pane 1 col
        assert!(
            position_kdl(kdl, 101, 40).is_err(),
            "expected error:\n{}",
            kdl
        );
    }

    // Percent children along the perpendicular axis of a fixed parent remain valid
    let valid = position_kdl(
        r#"layout { pane size=20 split_direction="vertical" { pane size="50%"; pane size="50%"; }; pane; }"#,
        100,
        40,
    )
    .unwrap();
    assert_eq!(valid.len(), 3);

    // Programmatic/deserialized overflow and 0% edge cases
    let mut space = PaneGeom {
        cols: Dimension::percent(100.0),
        rows: Dimension::percent(100.0),
        ..Default::default()
    };
    space.cols.set_inner(100);
    space.rows.set_inner(40);
    for sizes in [
        vec![
            Some(SplitSize::Fixed(usize::MAX)),
            Some(SplitSize::Fixed(2)),
        ],
        vec![Some(SplitSize::Percent(0))],
    ] {
        let layout = TiledPaneLayout {
            children: sizes
                .into_iter()
                .map(|split_size| TiledPaneLayout {
                    split_size,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        assert!(layout
            .position_panes_in_space(&space, None, false, false, &mut HashMap::new())
            .is_err());
    }
}
