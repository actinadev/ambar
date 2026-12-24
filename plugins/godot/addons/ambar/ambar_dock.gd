@tool
extends VBoxContainer
## The Ambar dock, built in code: changes with check boxes, message, Submit, Get latest, conflicts,
## files checked out by you, locks of others, Open Ambar.

const Runner := preload("ambar_runner.gd")
## Godot's sidecar files travel with their asset (same list as plugin.gd).
const PARTNER_SUFFIXES: Array[String] = [".import", ".uid"]

## The EditorPlugin (plugin.gd). Untyped to avoid a cyclic preload.
var plugin: Object

var _status_label: Label
var _refresh_button: Button
var _sync_button: Button
var _open_button: Button
var _error_label: Label
var _message_label: Label
var _setup_box: VBoxContainer
var _main: VBoxContainer

var _changes_title: Label
var _changes: Tree
var _message_edit: TextEdit
var _submit_button: Button

var _conflicts_box: VBoxContainer
var _conflicts: Tree
var _mine_box: VBoxContainer
var _mine: Tree
var _others_box: VBoxContainer
var _others: Tree
var _selection_button: Button

var _excluded: Dictionary = {}   # lower-case workspace path -> true (unticked)
var _menu: PopupMenu
var _menu_path := ""
var _built := false

enum { MENU_REVERT, MENU_CHECKOUT, MENU_RELEASE, MENU_HISTORY, MENU_SHOW }


func _ready() -> void:
	_build()
	update_view()


func _build() -> void:
	if _built:
		return
	_built = true
	size_flags_vertical = Control.SIZE_EXPAND_FILL

	var bar := HBoxContainer.new()
	add_child(bar)
	_refresh_button = _button(bar, "Refresh", "Read the workspace state again", _on_refresh)
	_sync_button = _button(bar, "Get latest", "Download what others submitted", _on_sync)
	_open_button = _button(bar, "Open Ambar", "The full Ambar app: history, shelves, trash, users, invites", _on_open)

	_status_label = Label.new()
	_status_label.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	_status_label.add_theme_font_size_override("font_size", 12)
	add_child(_status_label)

	_error_label = _wrapped_label()
	add_child(_error_label)
	_message_label = _wrapped_label()
	add_child(_message_label)

	_setup_box = VBoxContainer.new()
	add_child(_setup_box)
	var setup_text := _wrapped_label()
	setup_text.text = "This Godot project is not inside an Ambar workspace.\nOpen Ambar to create a project from this folder or to get one from a server, or in a terminal: ambar create (or ambar clone <project>)."
	_setup_box.add_child(setup_text)

	var scroll := ScrollContainer.new()
	scroll.size_flags_vertical = Control.SIZE_EXPAND_FILL
	scroll.horizontal_scroll_mode = ScrollContainer.SCROLL_MODE_DISABLED
	add_child(scroll)
	_main = VBoxContainer.new()
	_main.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	scroll.add_child(_main)

	# Conflicts
	_conflicts_box = VBoxContainer.new()
	_main.add_child(_conflicts_box)
	_conflicts_box.add_child(_title("Conflicts"))
	var help := _wrapped_label()
	help.text = "Changed here and on the server. Text files contain conflict markers: edit them, then Mark merged. Binary files: keep yours or take theirs."
	_conflicts_box.add_child(help)
	_conflicts = _tree(1, 90)
	_conflicts_box.add_child(_conflicts)
	var cbar := HBoxContainer.new()
	_conflicts_box.add_child(cbar)
	_button(cbar, "Keep mine", "Keep my bytes, based on the server's latest", _on_resolve.bind("mine"))
	_button(cbar, "Take theirs", "My version goes to .ambar/trash", _on_resolve.bind("theirs"))
	_button(cbar, "Mark merged", "I removed the conflict markers by hand", _on_resolve.bind("merged"))

	# Changes
	var head := HBoxContainer.new()
	_main.add_child(head)
	_changes_title = _title("Changes")
	_changes_title.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	head.add_child(_changes_title)
	_button(head, "All", "Tick every change", _on_all.bind(true))
	_button(head, "None", "Untick every change", _on_all.bind(false))
	_changes = _tree(2, 180)
	_changes.set_column_expand(1, false)
	_changes.set_column_custom_minimum_width(1, 80)
	_changes.item_edited.connect(_on_change_ticked)
	_changes.item_mouse_selected.connect(_on_change_clicked)
	_changes.item_activated.connect(_on_change_activated)
	_main.add_child(_changes)

	_message_edit = TextEdit.new()
	_message_edit.placeholder_text = "What changed and why"
	_message_edit.custom_minimum_size = Vector2(0, 64)
	_message_edit.wrap_mode = TextEdit.LINE_WRAPPING_BOUNDARY
	_message_edit.text_changed.connect(_on_message_changed)
	_main.add_child(_message_edit)
	_submit_button = Button.new()
	_submit_button.text = "Submit"
	_submit_button.pressed.connect(_on_submit)
	_main.add_child(_submit_button)

	# Checked out by me
	_mine_box = VBoxContainer.new()
	_main.add_child(_mine_box)
	_mine_box.add_child(_title("Checked out by you, unchanged"))
	_mine = _tree(1, 70)
	_mine_box.add_child(_mine)
	var mbar := HBoxContainer.new()
	_mine_box.add_child(mbar)
	_button(mbar, "Release selected", "Unlock so others can edit", _on_release_selected)

	# Locks of others
	_others_box = VBoxContainer.new()
	_main.add_child(_others_box)
	_others_box.add_child(_title("Locked by others"))
	_others = _tree(2, 90)
	_others.set_column_expand(1, false)
	_others.set_column_custom_minimum_width(1, 140)
	_others_box.add_child(_others)

	_selection_button = Button.new()
	_selection_button.text = "Check out selected files"
	_selection_button.tooltip_text = "Checks out what is selected in the FileSystem dock (or the open scene). Godot 4.4+ also has Ambar items in the FileSystem context menu."
	_selection_button.pressed.connect(_on_checkout_selected)
	_main.add_child(_selection_button)

	_menu = PopupMenu.new()
	_menu.add_item("Revert…", MENU_REVERT)
	_menu.add_item("Check out", MENU_CHECKOUT)
	_menu.add_item("Release lock", MENU_RELEASE)
	_menu.add_item("History", MENU_HISTORY)
	_menu.add_item("Show in FileSystem", MENU_SHOW)
	_menu.id_pressed.connect(_on_menu)
	add_child(_menu)


# ───────────────────────── building blocks ─────────────────────────

func _button(parent: Control, text: String, tip: String, cb: Callable) -> Button:
	var b := Button.new()
	b.text = text
	b.tooltip_text = tip
	b.pressed.connect(cb)
	parent.add_child(b)
	return b


func _wrapped_label() -> Label:
	var l := Label.new()
	l.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	l.custom_minimum_size = Vector2(120, 0)
	return l


func _title(text: String) -> Label:
	var l := Label.new()
	l.text = text
	l.add_theme_font_override("font", get_theme_font("bold", "EditorFonts"))
	return l


func _tree(columns: int, min_height: int) -> Tree:
	var t := Tree.new()
	t.columns = columns
	t.hide_root = true
	t.allow_rmb_select = true
	t.select_mode = Tree.SELECT_MULTI
	t.custom_minimum_size = Vector2(0, min_height)
	t.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	return t


func _color(color_name: String) -> Color:
	return get_theme_color(color_name, "Editor")


# ───────────────────────── view ─────────────────────────

func clear_message() -> void:
	if _message_edit:
		_message_edit.text = ""
	_excluded.clear()


func update_view() -> void:
	if not _built or plugin == null:
		return
	var busy: String = plugin.busy_label
	var in_workspace: bool = plugin.root != ""
	_refresh_button.disabled = busy != "" or not in_workspace
	_sync_button.disabled = busy != "" or not in_workspace
	_setup_box.visible = not in_workspace
	_main.visible = in_workspace

	var err: Variant = plugin.last_error
	_error_label.visible = err != null
	if err != null:
		_error_label.text = Runner.describe_error(err)
		_error_label.add_theme_color_override("font_color", _color("warning_color") if str(err.get("code", "")) == "offline" else _color("error_color"))
	_message_label.visible = plugin.message != ""
	_message_label.text = plugin.message
	_message_label.add_theme_color_override("font_color", _color("warning_color") if plugin.message_is_error else _color("success_color"))

	var s: Dictionary = plugin.status
	if busy != "":
		_status_label.text = busy + "…"
	elif s.is_empty():
		_status_label.text = "Reading the workspace…" if plugin.refreshing else ""
	else:
		var w: Dictionary = s.get("workspace", {})
		var synced := int(s.get("synced_to", 0))
		var head_rev := int(s.get("head", 0))
		var at := ("at %d of %d" % [synced, head_rev]) if head_rev > synced else ("at %d" % synced)
		_status_label.text = "%s · %s · %s · %s" % [str(w.get("project", {}).get("name", "")), str(w.get("user", "")), "online" if s.get("online", false) else "OFFLINE", at]
	var incoming := int(s.get("incoming_total", 0))
	_sync_button.text = ("Get latest (%d)" % incoming) if incoming > 0 else "Get latest"

	_fill_changes(s)
	_fill_conflicts(s)
	_fill_mine(s)
	_fill_others(s)
	_update_submit()


func _fill_changes(s: Dictionary) -> void:
	_changes.clear()
	var root_item := _changes.create_item()
	var list: Array = s.get("changes", [])
	var shown := 0
	for f in list:
		if str(f.get("state", "")) == "conflict":
			continue
		var path := str(f.get("path", ""))
		var item := _changes.create_item(root_item)
		item.set_cell_mode(0, TreeItem.CELL_MODE_CHECK)
		item.set_editable(0, true)
		item.set_checked(0, not _excluded.has(plugin.key(path)))
		item.set_text(0, path)
		item.set_metadata(0, path)
		item.set_text(1, str(f.get("state", "")))
		var tip := path + "\n" + str(f.get("state", ""))
		var lock: Variant = f.get("lock")
		if typeof(lock) == TYPE_DICTIONARY:
			tip += "\n" + ("Checked out by you" if lock.get("mine", false) else "Locked by " + plugin.holder(lock))
		var warnings: Array = f.get("warnings", [])
		for w in warnings:
			tip += "\n⚠ " + _warning_text(str(w))
		if not warnings.is_empty() or (typeof(lock) == TYPE_DICTIONARY and not lock.get("mine", false)):
			item.set_custom_color(0, _color("warning_color"))
		item.set_tooltip_text(0, tip)
		item.set_tooltip_text(1, tip)
		shown += 1
	_changes_title.text = "Changes (%d)" % shown


func _fill_conflicts(s: Dictionary) -> void:
	_conflicts.clear()
	var root_item := _conflicts.create_item()
	var n := 0
	for f in s.get("changes", []):
		if str(f.get("state", "")) != "conflict":
			continue
		var item := _conflicts.create_item(root_item)
		item.set_text(0, str(f.get("path", "")))
		item.set_metadata(0, str(f.get("path", "")))
		n += 1
	_conflicts_box.visible = n > 0


func _fill_mine(s: Dictionary) -> void:
	_mine.clear()
	var root_item := _mine.create_item()
	var list: Array = s.get("checked_out", [])
	for f in list:
		var item := _mine.create_item(root_item)
		item.set_text(0, str(f.get("path", "")))
		item.set_metadata(0, str(f.get("path", "")))
	_mine_box.visible = not list.is_empty()


func _fill_others(s: Dictionary) -> void:
	_others.clear()
	var root_item := _others.create_item()
	var list: Array = s.get("others", [])
	for l in list:
		var item := _others.create_item(root_item)
		item.set_text(0, str(l.get("path", "")))
		var who := str(l.get("user", ""))
		var agent: Variant = l.get("agent")
		if typeof(agent) == TYPE_STRING and agent != "":
			who += " (AI: %s)" % agent
		item.set_text(1, who)
		var tip: String = "Locked by " + str(plugin.holder(l))
		item.set_tooltip_text(0, tip)
		item.set_tooltip_text(1, tip)
	_others_box.visible = not list.is_empty()


func _warning_text(w: String) -> String:
	match w:
		"not_checked_out":
			return "Changed without a checkout; nobody holds the lock"
		"locked_by_other":
			return "Someone else holds the lock: this cannot be submitted"
		"outdated":
			return "A newer revision exists on the server"
		"meta_mismatch":
			return "The file and its sidecar (.import/.uid) are not changed together"
	return w.replace("_", " ")


func _ticked() -> Array:
	var out: Array = []
	var root_item := _changes.get_root()
	if root_item == null:
		return out
	var item := root_item.get_first_child()
	while item != null:
		if item.is_checked(0):
			out.append(str(item.get_metadata(0)))
		item = item.get_next()
	return out


func _selected(tree: Tree) -> Array:
	var out: Array = []
	var item := tree.get_next_selected(null)
	while item != null:
		out.append(str(item.get_metadata(0)))
		item = tree.get_next_selected(item)
	return out


func _update_submit() -> void:
	var s: Dictionary = plugin.status
	var n := _ticked().size()
	var conflicts := int(s.get("conflicts", 0))
	_submit_button.text = "Submit %d file(s)" % n
	_submit_button.disabled = plugin.busy_label != "" or n == 0 or _message_edit.text.strip_edges() == "" or conflicts > 0 or not s.get("online", false)
	if conflicts > 0:
		_submit_button.tooltip_text = "Resolve the conflicts first."
	elif not s.get("online", false):
		_submit_button.tooltip_text = "The server is offline."
	else:
		_submit_button.tooltip_text = "Send the ticked files to the server as one change. Sidecar files (.import, .uid) go with their asset."


# ───────────────────────── events ─────────────────────────

func _on_refresh() -> void:
	plugin.refresh()


func _on_sync() -> void:
	plugin.sync()


func _on_open() -> void:
	plugin.open_app()


func _on_all(on: bool) -> void:
	_excluded.clear()
	if not on:
		for f in plugin.changes():
			_excluded[plugin.key(str(f.get("path", "")))] = true
	update_view()


func _on_change_ticked() -> void:
	var item := _changes.get_edited()
	if item == null:
		return
	var path := str(item.get_metadata(0))
	var on := item.is_checked(0)
	var keys: Array = [plugin.key(path)]
	# Sidecars travel with their asset.
	for suffix in PARTNER_SUFFIXES:
		if path.to_lower().ends_with(suffix):
			keys.append(plugin.key(path.substr(0, path.length() - suffix.length())))
		else:
			keys.append(plugin.key(path + suffix))
	for k in keys:
		if on:
			_excluded.erase(k)
		else:
			_excluded[k] = true
	# Re-tick partners shown in the list, after the Tree finished its own edit.
	call_deferred("update_view")


func _on_change_clicked(_pos: Vector2, button: int) -> void:
	if button != MOUSE_BUTTON_RIGHT:
		return
	var item := _changes.get_selected()
	if item == null:
		return
	_menu_path = str(item.get_metadata(0))
	_menu.position = Vector2i(DisplayServer.mouse_get_position())
	_menu.reset_size()
	_menu.popup()


func _on_change_activated() -> void:
	var item := _changes.get_selected()
	if item != null:
		_show_in_filesystem(str(item.get_metadata(0)))


func _on_menu(id: int) -> void:
	if _menu_path == "":
		return
	var paths: Array = [_menu_path]
	match id:
		MENU_REVERT:
			plugin.revert(paths)
		MENU_CHECKOUT:
			plugin.checkout(paths)
		MENU_RELEASE:
			plugin.release(paths)
		MENU_HISTORY:
			plugin.history(_menu_path)
		MENU_SHOW:
			_show_in_filesystem(_menu_path)


func _show_in_filesystem(ws: String) -> void:
	var res: String = plugin.res_of(ws)
	if res != "" and FileAccess.file_exists(res):
		EditorInterface.get_file_system_dock().navigate_to_path(res)


func _on_message_changed() -> void:
	_update_submit()


func _on_submit() -> void:
	plugin.submit(_ticked(), _message_edit.text)


func _on_resolve(how: String) -> void:
	var paths := _selected(_conflicts)
	if paths.is_empty():
		plugin.set_message("Select a conflict in the list first.", true)
		return
	plugin.resolve(paths, how)


func _on_release_selected() -> void:
	var paths := _selected(_mine)
	if paths.is_empty():
		plugin.set_message("Select files in the list first.", true)
		return
	plugin.release(paths)


func _on_checkout_selected() -> void:
	var paths: Array = plugin.selected_ws_paths()
	if paths.is_empty():
		plugin.set_message("Nothing selected inside the workspace.", true)
		return
	plugin.checkout(paths)
