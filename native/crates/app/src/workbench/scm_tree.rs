//! scmViewPane.ts view modes: the list sorted by `SCMTreeSorter` (path, name or status), and the tree of
//! `ResourceTree` folders, compressed with `scm.compactFolders`, folders before files. The mode is `scm.viewMode` in
//! workspace storage, `scm.defaultViewMode` when unset.

use std::path::{Path, PathBuf};
use std::collections::HashMap;

use gpui::{Bounds, ClickEvent, Context, Div, MouseButton, MouseDownEvent, Stateful, Window, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::scm_view::{INDENT, ROW_HEIGHT, TWISTIE};
use crate::commands::Outcome;
use crate::explorer::compare_file_names;
use crate::file_icons::FolderIcon;
use crate::menus::MenuId;
use crate::scm::{Group, Provider, Resource};
use crate::search_model::compare_paths;

const VIEW_MODE_KEY: &str = "scm.viewMode";
const VIEW_SORT_KEY: &str = "scm.viewSortKey";

/// One row below a group: a folder (path relative to the root, its label with compressed parents joined by `/`) or a
/// resource, with its tree depth.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeRow {
    Folder { path: PathBuf, label: String, depth: usize },
    Resource { index: usize, depth: usize },
}

impl Workbench {
    pub(super) fn register_scm_view_mode_commands(&mut self) {
        for (ids, mode) in [(["workbench.scm.action.setListViewMode", "workbench.scm.action.setListViewModeNavigation"], "list"), (["workbench.scm.action.setTreeViewMode", "workbench.scm.action.setTreeViewModeNavigation"], "tree")] {
            for id in ids {
                self.commands.register(id, move |workbench, _, _, cx| {
                    workbench.workspace_storage.lock().unwrap().set(VIEW_MODE_KEY, mode.to_string());
                    cx.notify();
                    Outcome::done()
                });
            }
        }
        for (id, key) in [("workbench.scm.action.setSortKey.name", "name"), ("workbench.scm.action.setSortKey.path", "path"), ("workbench.scm.action.setSortKey.status", "status")] {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.workspace_storage.lock().unwrap().set(VIEW_SORT_KEY, key.to_string());
                cx.notify();
                Outcome::done()
            });
        }
    }

    /// `ResourceRenderer` of a folder node: twistie, folder icon, the compressed label and `MenuId.SCMResourceFolderContext`
    /// inline on hover and as its context menu, run with the folder's resources (`RepositoryPaneActionRunner`).
    pub(super) fn scm_folder_row(&self, provider: &Provider, group: &Group, path: PathBuf, label: String, depth: usize, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let foreground = self.foreground_or("sideBar.foreground");
        let key = (provider.handle, group.handle, path);
        let expanded = !self.scm.collapsed_folders.contains(&key);
        let icon = self.file_icons.as_ref().and_then(|icons| icons.folder_icon(FolderIcon { path: Path::new(&label), is_root: false, expanded }, self.theme.kind, 13., ROW_HEIGHT, foreground));
        let label_margin = if icon.is_some() { 6. } else { 3. };
        let id = gpui::SharedString::from(format!("scm-folder-{}-{}-{}", provider.handle, group.handle, key.2.display()));
        let context = self.scm_context(provider, Some(group), None, window);
        let root = super::host_requests::uri_parts(&provider.root_uri).map(|(_, path)| path).unwrap_or_default();
        let folder = root.join(&key.2);
        let action_folder = key.clone();
        let args: std::rc::Rc<dyn Fn(&Workbench) -> Vec<Value>> = std::rc::Rc::new(move |workbench| workbench.scm_folder_args(&action_folder));
        // renderCompressedElements: `fileDecorations: { colors: false, badges: true }`; labels.ts titles the label with
        // its path, then the decoration's tooltip.
        let decoration = self.file_decoration(&folder, true);
        let badge = self.decoration_badge(decoration.as_ref(), foreground);
        let title = match decoration.as_ref().and_then(|decoration| decoration.tooltip.as_deref()) {
            Some(tooltip) => format!("{} \u{2022} {tooltip}", crate::quick_input::path_label(&folder, None)),
            None => crate::quick_input::path_label(&folder, None),
        };
        let hover = self.hover_target(gpui::SharedString::from(format!("{id}-hover")), super::hover::HoverContent::Text(title), super::hover::HoverOptions::mouse());
        let actions = self.inline_actions_with_args(MenuId::ScmResourceFolderContext, None, &context, id.to_string(), args.clone(), foreground, cx);
        let selector = id.to_string();
        div()
            .id(id.clone())
            .debug_selector(move || selector)
            .group(id.clone())
            .h(px(ROW_HEIGHT))
            .relative()
            // A group's children: one tree level (8px) further in than the group row's twistie.
            .pl(px(INDENT * (2 + depth) as f32 + 3.))
            .pr(px(8.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|row| row.bg(self.color("list.hoverBackground")))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                if !workbench.scm.collapsed_folders.remove(&key) {
                    workbench.scm.collapsed_folders.insert(key.clone());
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                let actions = crate::menus::menu_group_actions(&workbench.menus, MenuId::ScmResourceFolderContext, &context, |group| group != "inline");
                let args = args(workbench);
                workbench.show_context_menu_actions(actions, &context, Bounds::new(event.position, Default::default()), args, window, cx);
            }))
            .child(hover)
            .child(self.icon(if expanded { "chevron-down" } else { "chevron-right" }, TWISTIE, 16., foreground))
            // explorerViewer.ts as the Explorer: a theme without folder icons (Seti) puts the label right after the twistie.
            .children(icon.map(|icon| icon.ml(px(3.))))
            .child(div().flex_1().min_w_0().ml(px(label_margin)).overflow_hidden().whitespace_nowrap().child(label))
            .child(div().invisible().group_hover(id, |actions| actions.visible()).child(actions))
            .children(badge)
    }

    /// Resolve the current folder's resources only when an action is invoked, never while rendering a row.
    fn scm_folder_args(&self, key: &(u64, u64, PathBuf)) -> Vec<Value> {
        let Some(provider) = self.scm.model.provider(key.0) else { return Vec::new() };
        let Some(group) = provider.groups.iter().find(|group| group.handle == key.1) else { return Vec::new() };
        let root = super::host_requests::uri_parts(&provider.root_uri).map(|(_, path)| path).unwrap_or_default();
        let paths: Vec<PathBuf> = group.resources.iter().map(resource_path).collect();
        folder_resources(&root.join(&key.2), &paths).into_iter().map(|index| Self::resource_arg(provider, group, &group.resources[index])).collect()
    }

    pub(super) fn scm_tree_mode(&self) -> bool {
        let stored = self.workspace_storage.lock().unwrap().get(VIEW_MODE_KEY).map(str::to_string);
        stored.map_or(self.setting("scm.defaultViewMode") == json!("tree"), |mode| mode == "tree")
    }

    /// `scm.viewSortKey` in workspace storage, `scm.defaultViewSortKey` when unset.
    pub(super) fn scm_sort_key(&self) -> String {
        let stored = self.workspace_storage.lock().unwrap().get(VIEW_SORT_KEY).map(str::to_string);
        stored.unwrap_or_else(|| self.setting("scm.defaultViewSortKey").as_str().unwrap_or("path").to_string())
    }

    /// The rows of one group's resources in the current view mode; folders in `collapsed` hide their children.
    pub(super) fn scm_rows(&self, root: &Path, resources: &[Resource], collapsed: &dyn Fn(&Path) -> bool) -> Vec<TreeRow> {
        if !self.scm_tree_mode() {
            return list_rows(resources, &self.scm_sort_key());
        }
        let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
        tree_rows(root, &paths, self.setting("scm.compactFolders") != json!(false), collapsed)
    }
}

fn resource_path(resource: &Resource) -> PathBuf {
    super::host_requests::uri_parts(&resource.uri).map(|(_, path)| path).unwrap_or_default()
}

/// `ResourceTree.collect` of the folder at `folder`: its resources depth first, each node's children in the order
/// they were added.
pub fn folder_resources(folder: &Path, paths: &[PathBuf]) -> Vec<usize> {
    let inside: Vec<(usize, Vec<String>)> = paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| path.strip_prefix(folder).ok().map(|relative| (index, relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect())))
        .collect();
    // A resource at the folder's own path is the node's element, collected before its children.
    let mut resources: Vec<usize> = inside.iter().filter(|(_, parts)| parts.is_empty()).map(|(index, _)| *index).collect();
    collect(&inside.iter().filter(|(_, parts)| !parts.is_empty()).map(|(index, parts)| (*index, parts.as_slice())).collect::<Vec<_>>(), &mut resources);
    resources
}

fn collect(nodes: &[(usize, &[String])], resources: &mut Vec<usize>) {
    // Bucket by first component in insertion order rather than scanning all siblings once per name.
    let mut positions = HashMap::new();
    let mut buckets: Vec<Vec<(usize, &[String])>> = Vec::new();
    for (index, parts) in nodes {
        let position = *positions.entry(&parts[0]).or_insert_with(|| {
            buckets.push(Vec::new());
            buckets.len() - 1
        });
        buckets[position].push((*index, &parts[1..]));
    }
    for bucket in buckets {
        let mut deeper = Vec::new();
        for (index, parts) in bucket {
            if parts.is_empty() {
                resources.push(index);
            } else {
                deeper.push((index, parts));
            }
        }
        collect(&deeper, resources);
    }
}

/// `SCMTreeSorter` in list mode.
pub fn list_rows(resources: &[Resource], sort_key: &str) -> Vec<TreeRow> {
    let mut order: Vec<usize> = (0..resources.len()).collect();
    let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
    let names: Vec<_> = paths.iter().map(|path| path.file_name().unwrap_or_default().to_string_lossy()).collect();
    let labels: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
    order.sort_by(|&a, &b| {
        let (one, other) = (&resources[a], &resources[b]);
        if sort_key == "name" {
            return compare_file_names(&names[a], &names[b]);
        }
        if sort_key == "status" && one.tooltip != other.tooltip {
            return one.tooltip.cmp(&other.tooltip);
        }
        compare_paths(&labels[a], &labels[b])
    });
    order.into_iter().map(|index| TreeRow::Resource { index, depth: 0 }).collect()
}

/// A `ResourceTree` folder: its child folders by name and its resources.
#[derive(Default)]
struct Folder {
    folders: Vec<(String, Folder)>,
    folder_indices: HashMap<String, usize>,
    resources: Vec<usize>,
}

/// `ResourceTree` of the resources at `paths` under `root`, then the rows of a compressible tree, folders first by name.
pub fn tree_rows(root: &Path, paths: &[PathBuf], compact: bool, collapsed: &dyn Fn(&Path) -> bool) -> Vec<TreeRow> {
    let mut top = Folder::default();
    for (index, path) in paths.iter().enumerate() {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let mut folder = &mut top;
        let parts: Vec<String> = relative.parent().into_iter().flat_map(|parent| parent.components()).map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
        for part in parts {
            let position = match folder.folder_indices.get(&part) {
                Some(&position) => position,
                None => {
                    let position = folder.folders.len();
                    folder.folder_indices.insert(part.clone(), position);
                    folder.folders.push((part, Folder::default()));
                    position
                }
            };
            folder = &mut folder.folders[position].1;
        }
        folder.resources.push(index);
    }
    let mut rows = Vec::new();
    push_children(&top, PathBuf::new(), 0, paths, compact, collapsed, &mut rows);
    rows
}

fn push_children(folder: &Folder, path: PathBuf, depth: usize, paths: &[PathBuf], compact: bool, collapsed: &dyn Fn(&Path) -> bool, rows: &mut Vec<TreeRow>) {
    let mut folders: Vec<_> = folder.folders.iter().collect();
    folders.sort_by(|a, b| compare_file_names(&a.0, &b.0));
    for (name, child) in folders {
        let mut label = name.clone();
        let mut child_path = path.join(name);
        let mut node = child;
        // compressedObjectTreeModel.ts: a folder whose only child is a folder joins it.
        while compact && node.resources.is_empty() && node.folders.len() == 1 {
            let (next_name, next) = &node.folders[0];
            label = format!("{label}/{next_name}");
            child_path = child_path.join(next_name);
            node = next;
        }
        rows.push(TreeRow::Folder { path: child_path.clone(), label, depth });
        if !collapsed(&child_path) {
            push_children(node, child_path, depth + 1, paths, compact, collapsed, rows);
        }
    }
    let mut files = folder.resources.clone();
    files.sort_by(|&a, &b| {
        let name = |index: usize| paths[index].file_name().unwrap_or_default().to_string_lossy().into_owned();
        compare_file_names(&name(a), &name(b))
    });
    rows.extend(files.into_iter().map(|index| TreeRow::Resource { index, depth }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources(paths: &[&str]) -> Vec<Resource> {
        paths.iter().map(|path| Resource { uri: json!({ "scheme": "file", "path": format!("/r/{path}") }), ..Resource::default() }).collect()
    }

    #[test]
    fn the_tree_puts_folders_first_and_compresses_single_folders() {
        let resources = resources(&["b.txt", "src/deep/x.ts", "a.txt", "lib/one.ts", "lib/sub/two.ts"]);
        let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
        let rows = tree_rows(Path::new("/r"), &paths, true, &|_| false);
        assert_eq!(
            rows,
            vec![
                TreeRow::Folder { path: "lib".into(), label: "lib".into(), depth: 0 },
                TreeRow::Folder { path: "lib/sub".into(), label: "sub".into(), depth: 1 },
                TreeRow::Resource { index: 4, depth: 2 },
                TreeRow::Resource { index: 3, depth: 1 },
                TreeRow::Folder { path: "src/deep".into(), label: "src/deep".into(), depth: 0 },
                TreeRow::Resource { index: 1, depth: 1 },
                TreeRow::Resource { index: 2, depth: 0 },
                TreeRow::Resource { index: 0, depth: 0 },
            ]
        );
        let collapsed = tree_rows(Path::new("/r"), &paths, true, &|path| path == Path::new("lib"));
        assert_eq!(collapsed.len(), 5);
    }

    /// A folder row's actions get `ResourceTree.collect` of its node: depth first in insertion order.
    #[test]
    fn a_folder_collects_its_resources_depth_first() {
        let resources = resources(&["src/b.ts", "src/deep/x.ts", "lib/one.ts", "src/a.ts", "src/deep/y.ts"]);
        let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
        assert_eq!(folder_resources(Path::new("/r/src"), &paths), [0, 1, 4, 3]);
        assert_eq!(folder_resources(Path::new("/r/src/deep"), &paths), [1, 4]);
    }

    #[test]
    fn wide_scm_tree_preserves_folder_and_resource_order() {
        let paths: Vec<PathBuf> = (0..10_000).rev().map(|index| PathBuf::from(format!("/r/folder-{index:05}/file.txt"))).collect();
        let rows = tree_rows(Path::new("/r"), &paths, true, &|_| false);
        assert_eq!(rows.len(), 20_000);
        assert_eq!(rows[0], TreeRow::Folder { path: "folder-00000".into(), label: "folder-00000".into(), depth: 0 });
        assert_eq!(rows[1], TreeRow::Resource { index: 9_999, depth: 1 });
        assert_eq!(folder_resources(Path::new("/r"), &paths), (0..10_000).collect::<Vec<_>>());
    }

    #[test]
    fn the_list_sorts_by_path_then_by_name() {
        let resources = resources(&["z/a.txt", "b.txt", "a/c.txt"]);
        let order = |rows: Vec<TreeRow>| rows.into_iter().map(|row| match row { TreeRow::Resource { index, .. } => index, TreeRow::Folder { .. } => usize::MAX }).collect::<Vec<_>>();
        assert_eq!(order(list_rows(&resources, "path")), [1, 2, 0]);
        assert_eq!(order(list_rows(&resources, "name")), [0, 1, 2]);
    }
}
