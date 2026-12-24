@tool
extends RefCounted
## Runs `ambar -C <project> --json …` on worker threads (Thread + OS.execute, available in every Godot 4).
## Results arrive on the main thread through poll(), which the plugin calls from _process().
##
## Envelope (docs/DESIGN.md §8): {"ok": true, "data": …} or {"ok": false, "error": {code, message, hint, paths}}.
## Paths go through a temporary file and `--paths-from`, because OS.execute cannot write to stdin and
## Windows command lines are limited to 32 KB.

const NOT_INSTALLED := "not_installed"
const TIMEOUT := "timeout"
const BAD_OUTPUT := "bad_output"

var exe_path := ""
## Absolute project directory, '/' separators, no trailing slash.
var project_dir := ""

var _jobs: Array = []        # {thread, callback, paths_file}
var _abandoned: Array = []   # jobs whose caller stopped waiting (timeout); joined later
var _counter := 0


## The executable: configured path, then PATH, then $AMBAR_HOME/bin and ~/.ambar/bin. "" when not found.
static func find_executable(configured: String) -> String:
	var windows := OS.get_name() == "Windows"
	var exe_name := "ambar.exe" if windows else "ambar"
	var c := configured.strip_edges().trim_prefix("\"").trim_suffix("\"")
	if c != "":
		if FileAccess.file_exists(c):
			return c
		if DirAccess.dir_exists_absolute(c) and FileAccess.file_exists(c.path_join(exe_name)):
			return c.path_join(exe_name)
	var sep := ";" if windows else ":"
	for dir in OS.get_environment("PATH").split(sep, false):
		var candidate: String = str(dir).strip_edges().trim_prefix("\"").trim_suffix("\"").path_join(exe_name)
		if FileAccess.file_exists(candidate):
			return candidate
	var homes: Array[String] = []
	if OS.get_environment("AMBAR_HOME") != "":
		homes.append(OS.get_environment("AMBAR_HOME"))
	var user := OS.get_environment("USERPROFILE") if windows else OS.get_environment("HOME")
	if user != "":
		homes.append(user.path_join(".ambar"))
	for h in homes:
		var candidate: String = h.path_join("bin").path_join(exe_name)
		if FileAccess.file_exists(candidate):
			return candidate
	return ""


## Starts `ambar <args>` (plus `--paths-from <file>` when paths are given). callback(result: Dictionary).
func run_async(args: PackedStringArray, paths: PackedStringArray, callback: Callable) -> void:
	var job := _start(args, paths)
	job["callback"] = callback
	if job.has("result"):
		callback.call(job["result"])
		return
	_jobs.append(job)


## Waits for the answer on the calling (main) thread, at most timeout_ms. Only for the checkout that must
## finish before a save; everything else uses run_async.
func run_blocking(args: PackedStringArray, paths: PackedStringArray, timeout_ms: int) -> Dictionary:
	var job := _start(args, paths)
	if job.has("result"):
		return job["result"]
	var thread: Thread = job["thread"]
	var deadline := Time.get_ticks_msec() + timeout_ms
	while thread.is_alive():
		if Time.get_ticks_msec() > deadline:
			# OS.execute cannot be interrupted: let it finish in the background and join it later.
			_abandoned.append(job)
			return fail(TIMEOUT, "ambar did not answer within %d s." % int(timeout_ms / 1000.0),
				"The server may be slow or unreachable. Try again, or run `ambar doctor`.")
		OS.delay_msec(15)
	return _finish(job)


## Delivers finished results. Call every frame from the main thread.
func poll() -> void:
	var i := 0
	while i < _jobs.size():
		var job: Dictionary = _jobs[i]
		var thread: Thread = job["thread"]
		if thread.is_alive():
			i += 1
			continue
		_jobs.remove_at(i)
		var result := _finish(job)
		var cb: Callable = job.get("callback", Callable())
		if cb.is_valid():
			cb.call(result)
	i = 0
	while i < _abandoned.size():
		var thread2: Thread = _abandoned[i]["thread"]
		if thread2.is_alive():
			i += 1
			continue
		_finish(_abandoned[i])
		_abandoned.remove_at(i)


func busy() -> bool:
	return not _jobs.is_empty()


## Joins every thread. Called when the plugin is disabled or the editor closes.
func shutdown() -> void:
	for job in _jobs + _abandoned:
		_finish(job)
	_jobs.clear()
	_abandoned.clear()


## Starts a long-running command (`ambar ui`) without waiting.
func launch(args: PackedStringArray) -> String:
	if exe_path == "" or not FileAccess.file_exists(exe_path):
		return "The ambar program was not found. Install Ambar, or set Editor Settings > ambar/executable_path."
	var argv := PackedStringArray(["-C", project_dir])
	argv.append_array(args)
	var pid := OS.create_process(exe_path, argv)
	if pid <= 0:
		return "Could not start %s." % exe_path
	return ""


static func fail(code: String, message: String, hint: String = "") -> Dictionary:
	var e := {"code": code, "message": message, "paths": []}
	if hint != "":
		e["hint"] = hint
	return {"ok": false, "error": e, "exit_code": -1}


## Reads the envelope; tolerates log lines before it (the last line starting with '{' wins).
static func parse_envelope(text: String) -> Dictionary:
	var t := text.strip_edges()
	var parsed: Variant = JSON.parse_string(t) if t.begins_with("{") else null
	if typeof(parsed) != TYPE_DICTIONARY:
		parsed = null
		var lines := t.split("\n")
		for k in range(lines.size() - 1, -1, -1):
			var line: String = lines[k].strip_edges()
			if line.begins_with("{"):
				var p: Variant = JSON.parse_string(line)
				if typeof(p) == TYPE_DICTIONARY:
					parsed = p
					break
	if typeof(parsed) != TYPE_DICTIONARY or not (parsed as Dictionary).has("ok"):
		return fail(BAD_OUTPUT, "ambar did not print a JSON answer.")
	var d: Dictionary = parsed
	if d["ok"]:
		return {"ok": true, "data": d.get("data"), "exit_code": 0}
	var err: Variant = d.get("error")
	if typeof(err) != TYPE_DICTIONARY:
		return fail("unknown", "ambar reported an error without details.")
	return {"ok": false, "error": err, "exit_code": 1}


## "message\n• path: reason\n\nhint" for an error dictionary.
static func describe_error(err: Variant) -> String:
	if typeof(err) != TYPE_DICTIONARY:
		return str(err)
	var e: Dictionary = err
	var s := str(e.get("message", ""))
	var paths: Variant = e.get("paths", [])
	if typeof(paths) == TYPE_ARRAY and not (paths as Array).is_empty():
		s += "\n"
		var n := 0
		for p in paths:
			if n == 8:
				s += "\n… and %d more" % ((paths as Array).size() - 8)
				break
			s += "\n• %s: %s" % [str(p.get("path", "")), str(p.get("message", ""))]
			n += 1
	var hint: Variant = e.get("hint")
	if typeof(hint) == TYPE_STRING and hint != "":
		s += "\n\n" + hint
	return s


# ── internals ──

func _start(args: PackedStringArray, paths: PackedStringArray) -> Dictionary:
	var job := {"thread": Thread.new(), "paths_file": ""}
	if exe_path == "" or not FileAccess.file_exists(exe_path):
		job["result"] = fail(NOT_INSTALLED, "The ambar program was not found.",
			"Install Ambar, or set Editor Settings > ambar/executable_path.")
		return job
	var argv := PackedStringArray(["-C", project_dir, "--json"])
	argv.append_array(args)
	if not paths.is_empty():
		_counter += 1
		var file := OS.get_user_data_dir().path_join("ambar-paths-%d-%d.txt" % [OS.get_process_id(), _counter])
		var f := FileAccess.open(file, FileAccess.WRITE)
		if f == null:
			job["result"] = fail("internal", "Could not write the temporary path list %s." % file)
			return job
		f.store_string("\n".join(paths) + "\n")
		f.close()
		job["paths_file"] = file
		argv.append("--paths-from")
		argv.append(file)
	var thread: Thread = job["thread"]
	thread.start(_work.bind(exe_path, argv))
	return job


func _finish(job: Dictionary) -> Dictionary:
	var result: Dictionary
	if job.has("result"):
		result = job["result"]
	else:
		var thread: Thread = job["thread"]
		if thread.is_started():
			result = thread.wait_to_finish()
		else:
			result = fail("internal", "The ambar job did not start.")
		job["result"] = result
	var file: String = job.get("paths_file", "")
	if file != "" and FileAccess.file_exists(file):
		DirAccess.remove_absolute(file)
		job["paths_file"] = ""
	return result


## Worker thread: no editor API here.
static func _work(exe: String, argv: PackedStringArray) -> Dictionary:
	var output: Array = []
	var code := OS.execute(exe, argv, output, false, false)
	var text := ""
	for chunk in output:
		text += str(chunk)
	if code == -1 and text.strip_edges() == "":
		return fail(NOT_INSTALLED, "Could not run %s." % exe, "Check Editor Settings > ambar/executable_path.")
	var r := parse_envelope(text)
	r["exit_code"] = code
	if not r["ok"] and r["error"].get("code", "") == BAD_OUTPUT:
		var detail := text.strip_edges()
		if detail.length() > 600:
			detail = detail.substr(0, 600) + "…"
		r["error"]["message"] = "ambar exited with code %d without a JSON answer.%s" % [code, ("\n" + detail) if detail != "" else ""]
		r["error"]["hint"] = "Run the same command in a terminal to see what happens, or run `ambar doctor`."
	return r
