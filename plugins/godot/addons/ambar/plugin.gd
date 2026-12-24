@tool
extends EditorPlugin
## Ambar for Godot 4.2+. Runs the `ambar` program with --json (docs/DESIGN.md §8).
##
## - A dock (built in code) with changes, message, Submit, Get latest, locks, conflicts, Open Ambar.
## - A toolbar banner when the scene or resource being edited is a lockable file that is read-only
##   (not checked out) or locked by someone else, with a "Check out" button.
## - Before Godot saves (EditorPlugin._apply_changes), an edited read-only scene/resource is checked out
##   synchronously with a short timeout; this is the only place the editor waits for the network.
## - FileSystem dock context menu on Godot 4.4+ (EditorContextMenuPlugin); the dock's
##   "Check out selected" button covers older versions.
## - Headless editor (CI, --headless): passive, like Unity's batch mode.

const Runner := preload("ambar_runner.gd")
const Dock := preload("ambar_dock.gd")

const SETTING_EXE := "ambar/executable_path"
const SETTING_INTERVAL := "ambar/refresh_seconds"
const SETTING_TIMEOUT := "ambar/checkout_timeout_seconds"
## Godot's sidecar files travel with their asset, like Unity's .meta.
const PARTNER_SUFFIXES: Array[String] = [".import", ".uid"]

var runner: Runner
var dock: Dock
var passive := false

## Absolute, '/' separators, no trailing slash.
var project_dir := ""
## Workspace root, or "" when the project is not inside an Ambar workspace.
var root := ""

## Last StatusReport (data of `ambar status`), {} until the first answer.
var status: Dictionary = {}
var last_error: Variant = null
var refreshing := false
var busy_label := ""
var message := ""
var message_is_error := false

## lower-case workspace path -> {"path", "file" (FileInfo or null), "lock" (LockView or null), "incoming"}
var index: Dictionary = {}
## lower-case workspace path -> FileInfo from `ambar info` (for the banner)
var info_cache: Dictionary = {}

var _next_refresh_ms := 0
var _refresh_again := false
var _was_focused := true
var _windows := false
var _banner: PanelContainer
var _banner_label: Label
var _banner_checkout: Button
var _banner_path := ""          # res:// path the banner is about
var _banner_query_ms := 0
var _dirty_read_only: Dictionary = {}   # res:// path -> true: edited while read-only
var _denied_until: Dictionary = {}      # res:// path -> ticks: last synchronous checkout was refused
var _context_plugin: Object = null
var _fs_debounce_ms := 0
var _ro_helper: Object = null
var _ro_checked := false


# ───────────────────────── lifecycle ─────────────────────────

func _get_plugin_name() -> String:
	return "Ambar"


func _enter_tree() -> void:
	_windows = OS.get_name() == "Windows"
	passive = DisplayServer.get_name() == "headless" and OS.get_environment("AMBAR_GODOT_TEST") == ""
	project_dir = _norm(ProjectSettings.globalize_path("res://"))
	_init_settings()
	runner = Runner.new()
	runner.project_dir = project_dir
	runner.exe_path = Runner.find_executable(_setting(SETTING_EXE, ""))
	root = find_workspace_root(project_dir)

	dock = Dock.new()
	dock.name = "Ambar"
	dock.plugin = self
	add_control_to_dock(DOCK_SLOT_RIGHT_UL, dock)

	_build_banner()
	add_control_to_container(CONTAINER_TOOLBAR, _banner)

	if passive:
		return
	scene_changed.connect(_on_scene_changed)
	resource_saved.connect(_on_resource_saved)
	if has_signal("scene_saved"):
		connect("scene_saved", _on_scene_saved)
	get_undo_redo().version_changed.connect(_on_version_changed)
	var inspector := EditorInterface.get_inspector()
	inspector.edited_object_changed.connect(_on_inspected_changed)
	inspector.property_edited.connect(_on_property_edited)
	EditorInterface.get_resource_filesystem().filesystem_changed.connect(_on_filesystem_changed)
	EditorInterface.get_editor_settings().settings_changed.connect(_on_settings_changed)
	_add_context_menu()
	set_process(true)
	request_refresh(0)


func _exit_tree() -> void:
	set_process(false)
	if not passive:
		_disconnect(scene_changed, _on_scene_changed)
		_disconnect(resource_saved, _on_resource_saved)
		if has_signal("scene_saved") and is_connected("scene_saved", _on_scene_saved):
			disconnect("scene_saved", _on_scene_saved)
		_disconnect(get_undo_redo().version_changed, _on_version_changed)
		var inspector := EditorInterface.get_inspector()
		_disconnect(inspector.edited_object_changed, _on_inspected_changed)
		_disconnect(inspector.property_edited, _on_property_edited)
		_disconnect(EditorInterface.get_resource_filesystem().filesystem_changed, _on_filesystem_changed)
		_disconnect(EditorInterface.get_editor_settings().settings_changed, _on_settings_changed)
		_remove_context_menu()
	if dock:
		remove_control_from_docks(dock)
		dock.queue_free()
		dock = null
	if _banner:
		remove_control_from_container(CONTAINER_TOOLBAR, _banner)
		_banner.queue_free()
		_banner = null
	if runner:
		runner.shutdown()


func _disconnect(sig: Signal, c: Callable) -> void:
	if sig.is_connected(c):
		sig.disconnect(c)


func _notification(what: int) -> void:
	if what == NOTIFICATION_APPLICATION_FOCUS_IN and not passive:
		request_refresh(0)


func _process(_delta: float) -> void:
	runner.poll()
	if passive:
		return
	var now := Time.get_ticks_msec()
	var focused := DisplayServer.window_is_focused()
	if focused and not _was_focused:
		_next_refresh_ms = 0
	_was_focused = focused
	if _fs_debounce_ms > 0 and now >= _fs_debounce_ms:
		_fs_debounce_ms = 0
		request_refresh(0)
	if root == "":
		# Not a workspace (yet): look again now and then; a file check, no process.
		if now >= _next_refresh_ms:
			_next_refresh_ms = now + 30000
			root = find_workspace_root(project_dir)
			if root != "":
				_next_refresh_ms = 0
		return
	if refreshing or busy_label != "":
		return
	if _next_refresh_ms == 0 or (focused and now >= _next_refresh_ms):
		refresh()


# ───────────────────────── settings ─────────────────────────

func _init_settings() -> void:
	var es := EditorInterface.get_editor_settings()
	_define(es, SETTING_EXE, "", TYPE_STRING, PROPERTY_HINT_GLOBAL_FILE, "*.exe" if OS.get_name() == "Windows" else "")
	_define(es, SETTING_INTERVAL, 15, TYPE_INT, PROPERTY_HINT_RANGE, "5,600,1")
	_define(es, SETTING_TIMEOUT, 20, TYPE_INT, PROPERTY_HINT_RANGE, "3,120,1")


func _define(es: EditorSettings, setting: String, value: Variant, type: int, hint: int, hint_string: String) -> void:
	if not es.has_setting(setting):
		es.set_setting(setting, value)
	es.set_initial_value(setting, value, false)
	es.add_property_info({"name": setting, "type": type, "hint": hint, "hint_string": hint_string})


func _setting(setting: String, fallback: Variant) -> Variant:
	var es := EditorInterface.get_editor_settings()
	return es.get_setting(setting) if es.has_setting(setting) else fallback


func _on_settings_changed() -> void:
	var exe := Runner.find_executable(str(_setting(SETTING_EXE, "")))
	if exe != runner.exe_path:
		runner.exe_path = exe
		request_refresh(0)


# ───────────────────────── paths ─────────────────────────

static func _norm(p: String) -> String:
	var s := p.replace("\\", "/")
	while s.length() > 1 and s.ends_with("/") and not s.ends_with(":/"):
		s = s.substr(0, s.length() - 1)
	return s


## Walks up from dir to the folder holding .ambar/workspace.json; "" when there is none.
static func find_workspace_root(dir: String) -> String:
	var d := _norm(dir)
	while d != "":
		if FileAccess.file_exists(d.path_join(".ambar").path_join("workspace.json")):
			return d
		var parent := d.get_base_dir()
		if parent == d or parent == "":
			break
		d = parent
	return ""


func _starts_with_dir(path: String, dir: String) -> bool:
	if path.length() <= dir.length() + 1 or path[dir.length()] != "/":
		return false
	var head := path.substr(0, dir.length())
	return head.nocasecmp_to(dir) == 0 if _windows else head == dir


## Workspace path of a res:// or absolute path, or "" when outside the workspace.
func ws_of(path: String) -> String:
	if root == "" or path == "":
		return ""
	var full := _norm(ProjectSettings.globalize_path(path) if path.begins_with("res://") else path)
	if not _starts_with_dir(full, root):
		return ""
	var rel := full.substr(root.length() + 1)
	if rel.to_lower() == ".ambar" or rel.to_lower().begins_with(".ambar/"):
		return ""
	return rel


func abs_of(ws: String) -> String:
	return root.path_join(ws)


## res:// path of a workspace path, or "" when it is outside the Godot project.
func res_of(ws: String) -> String:
	var full := abs_of(ws)
	if not _starts_with_dir(full, project_dir):
		return ""
	return "res://" + full.substr(project_dir.length() + 1)


static func key(ws: String) -> String:
	return ws.replace("\\", "/").to_lower()


## Read-only bit on disk. FileAccess.get_read_only_attribute is compiled in a tiny helper script only when
## the engine has it, so that this file parses on every 4.x; without it the cached `info` answer is used.
func is_read_only(full: String) -> bool:
	if not FileAccess.file_exists(full):
		return false
	if _ro_helper == null and not _ro_checked:
		_ro_checked = true
		if ClassDB.class_has_method("FileAccess", "get_read_only_attribute"):
			var helper := GDScript.new()
			helper.source_code = "extends RefCounted\nfunc read_only(p: String) -> bool:\n\treturn FileAccess.get_read_only_attribute(p)\n"
			if helper.reload() == OK:
				_ro_helper = helper.new()
	if _ro_helper != null:
		return bool(_ro_helper.call("read_only", full))
	var f: Variant = info_cache.get(key(ws_of(full)))
	if typeof(f) == TYPE_DICTIONARY:
		return not bool(f.get("writable", true))
	var e: Variant = index.get(key(ws_of(full)))
	if typeof(e) == TYPE_DICTIONARY and typeof(e["file"]) == TYPE_DICTIONARY:
		return not bool(e["file"].get("writable", true))
	return false


## The lock of someone else on this workspace path (LockView/LockInfo dictionary), or null.
func other_lock(ws: String) -> Variant:
	var e: Variant = index.get(key(ws))
	if typeof(e) == TYPE_DICTIONARY and typeof(e["lock"]) == TYPE_DICTIONARY and not bool(e["lock"].get("mine", false)):
		return e["lock"]
	var f: Variant = info_cache.get(key(ws))
	if typeof(f) == TYPE_DICTIONARY and typeof(f.get("lock")) == TYPE_DICTIONARY and not bool(f["lock"].get("mine", false)):
		return f["lock"]
	return null


static func holder(lock: Variant) -> String:
	if typeof(lock) != TYPE_DICTIONARY:
		return "someone else"
	var s := "you" if bool(lock.get("mine", false)) else str(lock.get("user", "someone"))
	var agent: Variant = lock.get("agent")
	if typeof(agent) == TYPE_STRING and agent != "":
		s += " (AI agent %s)" % agent
	var device := str(lock.get("device", ""))
	if device != "":
		s += " on " + device
	var since := int(lock.get("since", 0))
	if since > 0:
		if since > 100000000000:
			since = int(since / 1000.0)
		s += " since " + Time.get_datetime_string_from_unix_time(since + _utc_offset_seconds(), true)
	return s


static func _utc_offset_seconds() -> int:
	return int(Time.get_time_zone_from_system().get("bias", 0)) * 60


# ───────────────────────── status ─────────────────────────

func active() -> bool:
	return root != "" and not passive


func request_refresh(delay_ms: int) -> void:
	if refreshing:
		_refresh_again = true
		return
	var at := 0 if delay_ms <= 0 else Time.get_ticks_msec() + delay_ms
	if _next_refresh_ms == 0 or at < _next_refresh_ms:
		_next_refresh_ms = at


func refresh() -> void:
	if root == "" or refreshing:
		return
	refreshing = true
	_next_refresh_ms = Time.get_ticks_msec() + int(_setting(SETTING_INTERVAL, 15)) * 1000
	if dock:
		dock.update_view()
	runner.run_async(PackedStringArray(["status"]), PackedStringArray(), _on_status)


func _on_status(r: Dictionary) -> void:
	refreshing = false
	_next_refresh_ms = 0 if _refresh_again else Time.get_ticks_msec() + int(_setting(SETTING_INTERVAL, 15)) * 1000
	_refresh_again = false
	if r["ok"]:
		apply_status(r["data"])
		last_error = null
	else:
		last_error = r["error"]
		if str(r["error"].get("code", "")) == "not_a_workspace":
			root = ""
			status = {}
			index = {}
		elif str(r["error"].get("code", "")) == Runner.NOT_INSTALLED:
			_next_refresh_ms = Time.get_ticks_msec() + 60000
	if dock:
		dock.update_view()
	_update_banner(false)


func apply_status(data: Variant) -> void:
	status = data if typeof(data) == TYPE_DICTIONARY else {}
	var ws_root := str(status.get("workspace", {}).get("root", ""))
	if ws_root != "":
		root = _norm(ws_root)
	index = build_index(status)
	info_cache.clear()


static func build_index(s: Dictionary) -> Dictionary:
	var idx := {}
	for f in s.get("changes", []):
		var e := _entry(idx, str(f.get("path", "")))
		e["file"] = f
		if typeof(f.get("lock")) == TYPE_DICTIONARY:
			e["lock"] = f["lock"]
	for f in s.get("checked_out", []):
		var e := _entry(idx, str(f.get("path", "")))
		if e["file"] == null:
			e["file"] = f
		var lock: Dictionary = f["lock"] if typeof(f.get("lock")) == TYPE_DICTIONARY else {"user": "", "since": 0}
		lock["mine"] = true
		e["lock"] = lock
	for l in s.get("others", []):
		var e := _entry(idx, str(l.get("path", "")))
		if e["lock"] == null:
			var view: Dictionary = (l as Dictionary).duplicate()
			view["mine"] = false
			e["lock"] = view
	for i in s.get("incoming", []):
		_entry(idx, str(i.get("path", "")))["incoming"] = i
	return idx


static func _entry(idx: Dictionary, path: String) -> Dictionary:
	var k := key(path)
	if not idx.has(k):
		idx[k] = {"path": path, "file": null, "lock": null, "incoming": null}
	return idx[k]


func changes() -> Array:
	return status.get("changes", [])


# ───────────────────────── operations ─────────────────────────

func set_message(text: String, is_error: bool) -> void:
	message = text
	message_is_error = is_error
	if is_error and text != "":
		push_warning("[Ambar] " + text)
	if dock:
		dock.update_view()


func _op(label: String, args: PackedStringArray, ws_paths: Array, on_ok: Callable, files_change := false) -> void:
	if not active():
		set_message("This project is not inside an Ambar workspace.", true)
		return
	if busy_label != "":
		set_message("Busy: %s. Try again when it has finished." % busy_label, false)
		return
	busy_label = label
	var stamps := _scene_stamps() if files_change else {}
	var full := PackedStringArray()
	for p in ws_paths:
		full.append(abs_of(str(p)))
	if dock:
		dock.update_view()
	runner.run_async(args, full, _op_finished.bind(label, on_ok, files_change, stamps))


func _op_finished(r: Dictionary, label: String, on_ok: Callable, files_change: bool, stamps: Dictionary) -> void:
	busy_label = ""
	if files_change:
		_after_files_changed(stamps)
	if r["ok"]:
		on_ok.call(r["data"])
	else:
		set_message("%s failed: %s" % [label, Runner.describe_error(r["error"])], true)
	request_refresh(0)
	_update_banner(true)
	if dock:
		dock.update_view()


## Adds .import/.uid partners (and the asset of a partner) that are among `candidates` (lower-case keys).
static func with_partners(ws_paths: Array, candidates: Dictionary) -> Array:
	var out: Array = []
	var seen := {}
	for p in ws_paths:
		var path := str(p)
		var group: Array = [path]
		for suffix in PARTNER_SUFFIXES:
			if path.to_lower().ends_with(suffix):
				group.append(path.substr(0, path.length() - suffix.length()))
			else:
				group.append(path + suffix)
		for i in range(group.size()):
			var g := str(group[i])
			if (i == 0 or candidates.has(key(g))) and not seen.has(key(g)):
				seen[key(g)] = true
				out.append(g)
	return out


func _changed_keys() -> Dictionary:
	var d := {}
	for f in changes():
		d[key(str(f.get("path", "")))] = true
	return d


func save_everything() -> void:
	if EditorInterface.has_method("save_all_scenes"):
		EditorInterface.call("save_all_scenes")
	elif EditorInterface.get_edited_scene_root() != null:
		EditorInterface.save_scene()


func submit(ws_paths: Array, text: String) -> void:
	if text.strip_edges() == "":
		set_message("Write a message that says what changed.", true)
		return
	if ws_paths.is_empty():
		set_message("Select at least one change to submit.", true)
		return
	save_everything()
	var paths := with_partners(ws_paths, _changed_keys())
	_op("Submitting %d file(s)" % paths.size(), PackedStringArray(["submit", "-m", text.strip_edges()]), paths, _submit_done)


func _submit_done(data: Variant) -> void:
	set_message("Submitted change %d: %d file(s), %s uploaded." % [int(data.get("change", 0)), int(data.get("files", 0)), _bytes(int(data.get("uploaded_bytes", 0)))], false)
	if dock:
		dock.clear_message()


func sync() -> void:
	save_everything()
	_op("Getting latest", PackedStringArray(["sync"]), [], _sync_done, true)


func _sync_done(data: Variant) -> void:
	var text := "Up to date at change %d: %d updated, %d deleted." % [int(data.get("synced_to", 0)), int(data.get("updated", 0)), int(data.get("deleted", 0))]
	var is_problem := false
	var conflicts: Array = data.get("conflicts", [])
	var skipped: Array = data.get("skipped", [])
	var merged: Array = data.get("merged", [])
	if not merged.is_empty():
		text += "\nMerged automatically: " + ", ".join(PackedStringArray(merged.slice(0, 5)))
	if not conflicts.is_empty():
		text += "\n%d conflict(s): resolve them in the Ambar dock." % conflicts.size()
		is_problem = true
	if not skipped.is_empty():
		text += "\n%d file(s) skipped (in use?). Get latest again to retry." % skipped.size()
		is_problem = true
	set_message(text, is_problem)


func revert(ws_paths: Array) -> void:
	if ws_paths.is_empty():
		return
	var paths := with_partners(ws_paths, _changed_keys())
	var list := "\n".join(PackedStringArray(paths.slice(0, 10)))
	if paths.size() > 10:
		list += "\n… and %d more" % (paths.size() - 10)
	_confirm("Throw away your changes to these files and release their locks?\n\n%s\n\nYour version is kept in .ambar/trash (`ambar restore`)." % list,
		"Revert", _do_revert.bind(paths))


func _do_revert(paths: Array) -> void:
	_op("Reverting %d file(s)" % paths.size(), PackedStringArray(["revert"]), paths, _revert_done, true)


func _revert_done(data: Variant) -> void:
	var skipped: Array = data.get("skipped", [])
	var done: Array = data.get("done", [])
	var text := "Reverted %d file(s)." % done.size()
	if not skipped.is_empty():
		text += " Skipped: %d." % skipped.size()
	set_message(text, not skipped.is_empty())


## how: mine, theirs or merged.
func resolve(ws_paths: Array, how: String) -> void:
	if ws_paths.is_empty():
		return
	if how == "theirs":
		_confirm("Replace your version of %d file(s) with the server's? Yours goes to .ambar/trash." % ws_paths.size(),
			"Take theirs", _do_resolve.bind(ws_paths, how))
	else:
		_do_resolve(ws_paths, how)


func _do_resolve(ws_paths: Array, how: String) -> void:
	_op("Resolving %d conflict(s)" % ws_paths.size(), PackedStringArray(["resolve", "--" + how]), ws_paths, _resolve_done.bind(how), true)


func _resolve_done(data: Variant, how: String) -> void:
	var done: Array = data.get("done", [])
	set_message("Resolved %d file(s) using %s." % [done.size(), how], false)


func checkout(ws_paths: Array) -> void:
	if ws_paths.is_empty():
		return
	var paths := ws_paths.duplicate()
	for p in ws_paths:
		for suffix in PARTNER_SUFFIXES:
			var partner := str(p) + suffix
			if is_read_only(abs_of(partner)):
				paths.append(partner)
	_op("Checking out %d file(s)" % paths.size(), PackedStringArray(["edit"]), paths, _report_edit.bind("Checked out"))


func release(ws_paths: Array) -> void:
	if ws_paths.is_empty():
		return
	_op("Releasing %d lock(s)" % ws_paths.size(), PackedStringArray(["unlock"]), ws_paths, _report_edit.bind("Released"))


func _report_edit(data: Variant, verb: String) -> void:
	var done: Array = data.get("done", [])
	var denied: Array = data.get("denied", [])
	var text := "%s %d file(s)." % [verb, done.size()]
	for d in denied.slice(0, 8):
		text += "\n• %s: %s" % [str(d.get("path", "")), _explain(d)]
	set_message(text, not denied.is_empty())


func _explain(problem: Variant) -> String:
	var s := str(problem.get("message", ""))
	if str(problem.get("code", "")) == "locked":
		var lock: Variant = other_lock(str(problem.get("path", "")))
		if lock != null and not s.contains(str(lock.get("user", ""))):
			s += " (locked by %s)" % holder(lock)
	elif str(problem.get("code", "")) == "outdated":
		s += " Get latest first, then check it out."
	return s


func history(ws_path: String) -> void:
	var args := PackedStringArray(["history"])
	if ws_path != "":
		args.append(abs_of(ws_path))
	args.append_array(PackedStringArray(["--limit", "50"]))
	_op("Reading history", args, [], _history_done.bind(ws_path))


func _history_done(data: Variant, ws_path: String) -> void:
	var lines := PackedStringArray()
	if typeof(data) == TYPE_ARRAY:
		for c in data:
			var who := str(c.get("user", ""))
			var agent: Variant = c.get("agent")
			if typeof(agent) == TYPE_STRING and agent != "":
				who += " (AI: %s)" % agent
			var when := Time.get_datetime_string_from_unix_time(int(c.get("time", 0)) + _utc_offset_seconds(), true)
			lines.append("#%d  %s  %s  %s" % [int(c.get("change", 0)), when, who, str(c.get("message", "")).split("\n")[0]])
	_show_text("History: %s" % (ws_path if ws_path != "" else "whole project"), "\n".join(lines) if not lines.is_empty() else "No changes yet.")


func open_app() -> void:
	runner.exe_path = Runner.find_executable(str(_setting(SETTING_EXE, "")))
	var err := runner.launch(PackedStringArray(["ui"]))
	set_message(err if err != "" else "Opening Ambar in your browser…", err != "")


## Workspace paths of what is selected in the FileSystem dock (4.3+), else the edited scene.
func selected_ws_paths() -> Array:
	var out: Array = []
	if EditorInterface.has_method("get_selected_paths"):
		for p in EditorInterface.call("get_selected_paths"):
			var ws := ws_of(str(p))
			if ws != "":
				out.append(ws)
	if out.is_empty():
		var scene := EditorInterface.get_edited_scene_root()
		if scene != null and scene.scene_file_path != "":
			var ws2 := ws_of(scene.scene_file_path)
			if ws2 != "":
				out.append(ws2)
	return out


# ───────────────────────── synchronous checkout before save ─────────────────────────

## Godot calls this before saving (and on some other occasions). If the scene or resource being edited
## has unsaved edits and its file is read-only, check it out now so that the save can succeed.
func _apply_changes() -> void:
	if not active():
		return
	for res_path in _dirty_read_only.keys():
		var ws := ws_of(str(res_path))
		if ws == "" or not is_read_only(abs_of(ws)):
			_dirty_read_only.erase(res_path)
			continue
		if Time.get_ticks_msec() < int(_denied_until.get(res_path, 0)):
			continue
		checkout_blocking(str(res_path))


## Checks out one res:// file (and its sidecars when read-only), waiting at most the checkout timeout.
func checkout_blocking(res_path: String) -> bool:
	var ws := ws_of(res_path)
	if ws == "":
		return true
	var paths := PackedStringArray([abs_of(ws)])
	for suffix in PARTNER_SUFFIXES:
		if is_read_only(abs_of(ws + suffix)):
			paths.append(abs_of(ws + suffix))
	var timeout := int(_setting(SETTING_TIMEOUT, 20)) * 1000
	var r := runner.run_blocking(PackedStringArray(["edit"]), paths, timeout)
	var problem := ""
	if not r["ok"]:
		var code := str(r["error"].get("code", ""))
		if code == "offline":
			problem = "The Ambar server cannot be reached, so %s stays read-only. Use the banner's Check out when the server is back, or `ambar edit --offline %s` to work without a lock." % [ws, ws]
		else:
			problem = Runner.describe_error(r["error"])
	else:
		var denied: Array = r["data"].get("denied", [])
		if not denied.is_empty():
			problem = "Ambar refused to check out %s: %s" % [ws, _explain(denied[0])]
	request_refresh(0)
	if problem != "" and is_read_only(abs_of(ws)):
		_denied_until[res_path] = Time.get_ticks_msec() + 60000
		set_message(problem + "\nThe file cannot be saved until it is checked out.", true)
		_update_banner(true)
		return false
	_dirty_read_only.erase(res_path)
	_denied_until.erase(res_path)
	_update_banner(true)
	return true


# ───────────────────────── editor signals ─────────────────────────

func _current_subject() -> String:
	var obj := EditorInterface.get_inspector().get_edited_object()
	if obj is Resource:
		var rp := (obj as Resource).resource_path
		if rp != "" and not rp.contains("::") and rp.begins_with("res://"):
			return rp
	var scene := EditorInterface.get_edited_scene_root()
	if scene != null and scene.scene_file_path != "":
		return scene.scene_file_path
	return ""


func _on_scene_changed(_scene_root: Node) -> void:
	_update_banner(true)


func _on_inspected_changed() -> void:
	_update_banner(false)


func _on_version_changed() -> void:
	var scene := EditorInterface.get_edited_scene_root()
	if scene != null and scene.scene_file_path != "":
		_mark_if_read_only(scene.scene_file_path)


func _on_property_edited(_property: String) -> void:
	var obj := EditorInterface.get_inspector().get_edited_object()
	if obj is Resource:
		var rp := (obj as Resource).resource_path
		if rp != "" and not rp.contains("::"):
			_mark_if_read_only(rp)


func _mark_if_read_only(res_path: String) -> void:
	if not active():
		return
	var ws := ws_of(res_path)
	if ws == "" or not is_read_only(abs_of(ws)):
		return
	if not _dirty_read_only.has(res_path):
		_dirty_read_only[res_path] = true
		_banner_path = ""
		_update_banner(true)


func _on_resource_saved(_resource: Resource) -> void:
	request_refresh(1500)


func _on_scene_saved(_filepath: String) -> void:
	request_refresh(1500)


func _on_filesystem_changed() -> void:
	_fs_debounce_ms = Time.get_ticks_msec() + 2000


# ───────────────────────── banner ─────────────────────────

func _build_banner() -> void:
	_banner = PanelContainer.new()
	_banner.visible = false
	var row := HBoxContainer.new()
	_banner.add_child(row)
	_banner_label = Label.new()
	_banner_label.vertical_alignment = VERTICAL_ALIGNMENT_CENTER
	row.add_child(_banner_label)
	_banner_checkout = Button.new()
	_banner_checkout.text = "Check out"
	_banner_checkout.tooltip_text = "Lock it on the Ambar server and make it writable"
	_banner_checkout.pressed.connect(_on_banner_checkout)
	row.add_child(_banner_checkout)


func _on_banner_checkout() -> void:
	if _banner_path == "":
		return
	var path := _banner_path
	_denied_until.erase(path)
	checkout_blocking(path)
	_banner_path = ""
	_update_banner(true)


## Shows the banner for the edited scene/resource when it is read-only or locked by someone else.
## `ask`: query `ambar info` for it (async) when the cache does not know it yet.
func _update_banner(ask: bool) -> void:
	if _banner == null:
		return
	var subject := _current_subject() if active() else ""
	var ws := ws_of(subject) if subject != "" else ""
	if ws == "":
		_banner.visible = false
		_banner_path = ""
		return
	var full := abs_of(ws)
	var lock: Variant = other_lock(ws)
	var read_only := is_read_only(full)
	var file_name := ws.get_file()
	var dirty := _dirty_read_only.has(subject)
	_banner_path = subject
	if lock != null:
		_banner_label.text = "  Ambar: %s is locked by %s.%s  " % [file_name, holder(lock), " Your edits cannot be saved." if dirty else ""]
		_banner_label.add_theme_color_override("font_color", EditorInterface.get_base_control().get_theme_color("error_color", "Editor"))
		_banner_checkout.visible = false
		_banner.visible = true
	elif read_only:
		_banner_label.text = "  Ambar: %s is read-only (not checked out).%s  " % [file_name, " You have unsaved edits: check it out to save them." if dirty else ""]
		_banner_label.add_theme_color_override("font_color", EditorInterface.get_base_control().get_theme_color("warning_color", "Editor"))
		_banner_checkout.visible = true
		_banner.visible = true
	else:
		_banner.visible = false
	if ask and Time.get_ticks_msec() - _banner_query_ms > 1500 and runner != null:
		_banner_query_ms = Time.get_ticks_msec()
		runner.run_async(PackedStringArray(["info"]), PackedStringArray([full]), _on_banner_info.bind(ws))


func _on_banner_info(r: Dictionary, ws: String) -> void:
	if r["ok"] and typeof(r["data"]) == TYPE_ARRAY and not (r["data"] as Array).is_empty():
		info_cache[key(ws)] = r["data"][0]
		_update_banner(false)


# ───────────────────────── FileSystem context menu (4.4+) ─────────────────────────

const _CONTEXT_MENU_SOURCE := """@tool
extends EditorContextMenuPlugin

var ambar: Object

func _popup_menu(_paths: PackedStringArray) -> void:
	if ambar == null or not ambar.active():
		return
	add_context_menu_item("Ambar: Check out", func(p): ambar.context_action("checkout", p))
	add_context_menu_item("Ambar: Revert…", func(p): ambar.context_action("revert", p))
	add_context_menu_item("Ambar: Release lock", func(p): ambar.context_action("release", p))
	add_context_menu_item("Ambar: History", func(p): ambar.context_action("history", p))
"""


func _add_context_menu() -> void:
	if not ClassDB.class_exists("EditorContextMenuPlugin") or not has_method("add_context_menu_plugin"):
		return
	var script := GDScript.new()
	script.source_code = _CONTEXT_MENU_SOURCE
	if script.reload() != OK:
		push_warning("[Ambar] Could not create the FileSystem context menu; use the dock instead.")
		return
	_context_plugin = script.new()
	_context_plugin.set("ambar", self)
	var slot := ClassDB.class_get_integer_constant("EditorContextMenuPlugin", "CONTEXT_SLOT_FILESYSTEM")
	call("add_context_menu_plugin", slot, _context_plugin)


func _remove_context_menu() -> void:
	if _context_plugin != null and has_method("remove_context_menu_plugin"):
		call("remove_context_menu_plugin", _context_plugin)
	_context_plugin = null


func context_action(what: String, paths: Variant) -> void:
	var ws: Array = []
	for p in paths:
		var w := ws_of(str(p))
		if w != "":
			ws.append(w)
	match what:
		"checkout":
			checkout(ws)
		"revert":
			revert(ws)
		"release":
			release(ws)
		"history":
			history(ws[0] if ws.size() == 1 else "")


# ───────────────────────── small UI helpers ─────────────────────────

func _confirm(text: String, ok_text: String, on_ok: Callable) -> void:
	var d := ConfirmationDialog.new()
	d.title = "Ambar"
	d.dialog_text = text
	d.ok_button_text = ok_text
	d.confirmed.connect(on_ok)
	d.confirmed.connect(d.queue_free)
	d.canceled.connect(d.queue_free)
	EditorInterface.get_base_control().add_child(d)
	d.popup_centered()


func _show_text(title: String, text: String) -> void:
	var d := AcceptDialog.new()
	d.title = title
	var box := TextEdit.new()
	box.text = text
	box.editable = false
	box.custom_minimum_size = Vector2(640, 360)
	d.add_child(box)
	d.confirmed.connect(d.queue_free)
	d.canceled.connect(d.queue_free)
	EditorInterface.get_base_control().add_child(d)
	d.popup_centered()


static func _bytes(b: int) -> String:
	if b < 1024:
		return "%d B" % b
	var v := float(b)
	var units := ["KiB", "MiB", "GiB", "TiB"]
	var u := -1
	while v >= 1024.0 and u < units.size() - 1:
		v /= 1024.0
		u += 1
	return "%.1f %s" % [v, units[u]]


func _scene_stamps() -> Dictionary:
	var d := {}
	for p in EditorInterface.get_open_scenes():
		d[p] = FileAccess.get_modified_time(p) if FileAccess.file_exists(p) else 0
	return d


## After files changed underneath the editor: rescan, and reload open scenes whose file changed
## (unless they have edits that could not be saved).
func _after_files_changed(before: Dictionary) -> void:
	EditorInterface.get_resource_filesystem().scan()
	for p in before.keys():
		var now := FileAccess.get_modified_time(p) if FileAccess.file_exists(p) else 0
		if now == int(before[p]):
			continue
		if _dirty_read_only.has(p):
			push_warning("[Ambar] %s changed on disk, but it has edits that were not saved; it was not reloaded." % p)
			continue
		if FileAccess.file_exists(p):
			EditorInterface.reload_scene_from_path(p)
