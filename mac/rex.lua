-- Rex shortcut for tcpro. One action, "Video Editor (tcpro)", bound in ~/.config/rex/init.lua:
--   dofile(os.getenv("HOME") .. "/path/to/tcpro/mac/rex.lua").setup{ key = "ctrl+a>e" }
-- The clapperboard icon in Rex's footer (mac/tcpro-orb.swift) runs the same action, so the key and the icon always agree.
-- It decides in this order, for the Rex window of the pane that was focused:
--   1. A floating pane labelled "tcpro" is already in that window: minimize it into Rex's capsule, or bring it back from there.
--   2. A cut is open in a Rex pane, in any window or session (a floating one in another tab too, so it is brought to you, not
--      opened twice): jump to that pane. A cut open only outside Rex is never started a second time: the action says so and stops.
--   3. Otherwise open the last cut in a new floating pane in that window. Rex draws the open and minimize motion itself.
-- It only acts when a person asked (a key or the palette), or when a script passes act=true. From `rex do tcpro_open` it says
-- what it would do and moves nothing. A script with act=true gets the real thing inside the session (open, minimize, restore,
-- focus); only a person switches the Rex app itself to another session (the jump in step 2, or the new session step 3 starts
-- when it has no window to float in). The icon says so with `rex do --origin palette`; a check script never does, so a check
-- cannot move anyone's view.
-- Scripts can also pass dir=CUT (open that cut, not the last one; only a pane that has that cut counts in step 2) and
-- home=FOLDER (the gallery folder, VS_HOME, the cut is registered in). The check scripts pass dir= so a run never acts on a cut
-- you have open, and home= wherever a pane is opened so the real gallery is never touched.
local M = {}

local HOME = os.getenv("HOME")
local REX = HOME .. "/.local/bin/rex"
local TCPRO = HOME .. "/.cargo/bin/tcpro"
local LABEL = "tcpro"                                   -- the label of the floating pane the cut opens in
local BOUNDS = { x = 0.08, y = 0.06, w = 0.84, h = 0.88 } -- a wide floating pane, as fractions of the window

local function run(argv, timeout)
  local r, err = rex.exec(argv, { timeout = timeout or 10 })
  if not r then error(tostring(err), 0) end
  return r
end

-- A rex command that must work: its own message if it does not.
local function rexcli(argv, timeout)
  local r = run(argv, timeout)
  if not r.ok then
    local why = ((r.stderr or "") ~= "" and r.stderr or r.stdout or ""):gsub("%s+$", "")
    error("rex " .. tostring(argv[2]) .. ": " .. why, 0)
  end
  return r
end

-- ps prints elapsed time as [[dd-]hh:]mm:ss.
local function seconds(etime)
  local days, rest = etime:match("^(%d+)%-(.+)$")
  local total = 0
  for part in (rest or etime):gmatch("%d+") do total = total * 60 + tonumber(part) end
  return (tonumber(days) or 0) * 86400 + total
end

-- Every `tcpro open DIR` (or the side-by-side tcpro-next) running now, newest first.
local function open_cuts()
  local found = {}
  for line in (run({ "/bin/ps", "-axo", "pid=,etime=,args=" }).stdout or ""):gmatch("[^\n]+") do
    local pid, etime, args = line:match("^%s*(%d+)%s+(%S+)%s+(.*)$")
    local dir = args and (args:match("^%S*/tcpro open (.+)$") or args:match("^tcpro open (.+)$")
      or args:match("^%S*/tcpro%-next open (.+)$") or args:match("^tcpro%-next open (.+)$"))
    if dir then
      dir = dir:gsub("%s+%-%-small%s*$", "")
      found[#found + 1] = { pid = pid, dir = dir, age = seconds(etime) }
    end
  end
  table.sort(found, function(a, b) return a.age < b.age end)
  return found
end

-- The Rex pane a running tcpro lives in: Rex puts REX_BLOCK in the environment of everything it starts.
local function block_of(pid)
  local env = run({ "/bin/ps", "eww", "-o", "command=", "-p", pid }).stdout or ""
  return env:match("%sREX_BLOCK=(%S+)")
end

-- The cut opened last: the first folder of tcpro's gallery list that is still there.
local function last_cut(home)
  local f = io.open((home or os.getenv("VS_HOME") or (HOME .. "/.local/state/visual-solutions")) .. "/projects.json")
  if not f then return nil end
  local text = f:read("*a")
  f:close()
  local list = rex.json.decode(text)
  for _, dir in ipairs(type(list) == "table" and list or {}) do
    if type(dir) == "string" and run({ "/bin/test", "-d", dir }).ok then return dir end
  end
end

-- The cut step 3 opens: the one a script names (dir=), else the last one of the gallery (home= names the gallery folder).
local function cut_to_open(args)
  return args.dir or last_cut(args.home)
end

-- The session and window a pane lives in. Reads only; the full block id names its session.
local function where_is(block)
  local r = rex.call("target.resolve", { kinds = { "block" }, queries = { block }, scope = { session = block } })
  local hit = r and r.results and r.results[1]
  if hit and hit.status == "resolved" and hit.target then return hit.target.session_id, hit.target.window_id end
end

-- The window of the pane that was focused: the one that holds ctx.block_id, else the session's active window. Nil when the
-- action was not given a session (a bare `rex do` from outside Rex). A new floating pane must be told its window: left out
-- it lands in whichever tab is active, which is not always the pane's own.
local function window_of(ctx)
  if not ctx.session_id then return nil end
  local view, err = rex.session.view{ session_id = ctx.session_id }
  if not view then error("tcpro: cannot read the Rex session: " .. tostring(err), 0) end
  local windows = view.windows or {}
  if ctx.block_id then
    for _, win in ipairs(windows) do
      for _, layer in ipairs(win.layers or {}) do
        for _, b in ipairs(layer.blocks or {}) do
          if b.block_id == ctx.block_id then return win end
        end
      end
    end
  end
  for _, win in ipairs(windows) do
    if win.window_id == view.active_window_id then return win end
  end
end

-- The floating layer labelled "tcpro" in a window, if there is one. A kind Rex adds later counts as floating, as the docs say.
local function tcpro_layer(win)
  for _, layer in ipairs(win.layers or {}) do
    if layer.kind ~= "tiled" then
      for _, b in ipairs(layer.blocks or {}) do
        if b.label == LABEL then return layer end
      end
    end
  end
end

function M.setup(opts)
  rex.action({
    name = "tcpro_open",
    title = "Video Editor (tcpro)",
    description = "Open the cut in a floating pane, minimize it into Rex's capsule, bring it back, or jump to a pane that has a cut open",
    keywords = "tcpro video editor cut film terminal float minimize capsule",
    args = { act = "boolean?", dir = "string?", home = "string?" },
    run = function(ctx, args)
      local person = ctx.origin == "key" or ctx.origin == "palette"
      local acts = person or args.act == true
      local win = window_of(ctx)

      -- 1. The floating pane is there: one press minimizes it, the next brings it back.
      local layer = win and tcpro_layer(win)
      if win and layer then
        local now = layer.state == "minimized" and "minimized" or "normal"
        local to = now == "minimized" and "normal" or "minimized"
        local seen = { layer_id = layer.layer_id, session_id = ctx.session_id, window_id = win.window_id }
        if not acts then
          seen.state, seen.would_set, seen.went = now, to, false
          return seen
        end
        -- focus goes with a restore only: Rex refuses it together with minimized, and a minimize moves focus on its own.
        local done, err = rex.session.set_layer_state{ session_id = ctx.session_id, layer_id = layer.layer_id, state = to, focus = to == "normal" or nil }
        if not done then error("tcpro: could not set the floating pane to " .. to .. ": " .. tostring(err), 0) end
        seen.state, seen.went = to, true
        return seen
      end

      -- 2. A cut open in a Rex pane, any window or session (a cut named with dir= only counts when it is that one). A floating
      -- pane in another tab lands here too: jumping to the one that exists is better than a second editor on the same cut.
      local cuts = {}
      for _, open in ipairs(open_cuts()) do
        if not args.dir or open.dir == args.dir then cuts[#cuts + 1] = open end
      end
      if #cuts > 0 then
        -- The newest cut that has a pane in Rex. One opened in another terminal does not hide an older one that does.
        local why
        for _, open in ipairs(cuts) do
          local block = block_of(open.pid)
          if not block then
            why = why or ("tcpro is open outside Rex: " .. open.dir)
          else
            local sid, wid = where_is(block)
            if sid then
              if acts then
                rexcli({ REX, "focus", "-s", sid, block })
                if person then pcall(rex.client.queue, "session.select", { session_id = sid }) end
              end
              return { open = open.dir, block = block, session_id = sid, window_id = wid, went = acts }
            end
            why = why or ("tcpro is open, but Rex has no pane " .. block)
          end
        end
        error(why, 0)
      end

      -- 3. Nothing is open: the last cut (or the one named) in a new floating pane in this window.
      local dir = cut_to_open(args)
      if not dir then error("tcpro: no cut yet; run tcpro open DIR in a pane", 0) end
      if args.dir and not run({ "/bin/test", "-d", dir }).ok then error("tcpro: no such cut folder: " .. dir, 0) end
      if not acts then
        return { would_open = dir, session_id = ctx.session_id, window_id = win and win.window_id, went = false }
      end
      if not run({ "/bin/test", "-x", TCPRO }).ok then error("tcpro: not installed at " .. TCPRO, 0) end
      if win then
        local command = { TCPRO, "open", dir }
        if args.home then command = { "/usr/bin/env", "VS_HOME=" .. args.home, TCPRO, "open", dir } end
        local made, err = rex.session.new_layer{
          session_id = ctx.session_id,
          window_id = win.window_id,
          bounds = BOUNDS,
          layout = { block = { flavor = "com.superlogical.terminal.shell", label = LABEL, options = { command = command, cwd = dir } } },
          focus = true,
        }
        if not made then error("tcpro: could not open a floating pane: " .. tostring(err), 0) end
        return { opened = dir, layer_id = made.layer_id, block_id = made.block_ids and made.block_ids[1],
                 session_id = ctx.session_id, window_id = win.window_id, went = true }
      end
      -- No window to float in (called from outside Rex with no session): a session of its own, as before.
      local made_argv = { REX, "new", "Video editor", "--keep-open", "--json" }
      if args.home then made_argv[#made_argv + 1] = "--env"; made_argv[#made_argv + 1] = "VS_HOME=" .. args.home end
      for _, part in ipairs({ "--", TCPRO, "open", dir }) do made_argv[#made_argv + 1] = part end
      local made = rex.json.decode(rexcli(made_argv, 20).stdout or "")
      local sid = type(made) == "table" and made.session_id or nil
      if sid and person then pcall(rex.client.queue, "session.select", { session_id = sid }) end
      return { started = dir, session_id = sid, went = true }
    end,
  })
  if opts and opts.key then rex.bind(opts.key, "tcpro_open") end
end

M.last_cut = last_cut   -- for scripts/rex-check.py, which runs both on a gallery folder of its own
M.cut_to_open = cut_to_open

return M
