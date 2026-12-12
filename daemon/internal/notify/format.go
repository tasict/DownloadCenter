package notify

import (
	"encoding/json"
	"fmt"
	"net/url"
	"regexp"
	"strconv"
	"strings"

	"downloadcenter/internal/core"
	"downloadcenter/internal/i18n"
	"downloadcenter/internal/qts"
)

// legacyLang is the language of every notification and chat reply up to
// 1.5.0; it stays the language of an account whose language is unknown.
const legacyLang = "TCH"

// tr gives a text of the notifications and chat replies (its English key
// is listed in i18n/notify-keys.json) in lang, with args for {0}, {1} ...
func tr(lang, key string, args ...string) string { return i18n.F(lang, key, args...) }

// msgIn puts a backend message (written in English, or in Traditional
// Chinese by 1.0.x) into lang.
func msgIn(lang, msg string) string { return i18n.T(lang, msg) }

// EventTypes lists every event type of INTEGRATION.md §3.
var EventTypes = []string{
	"task.added", "task.started", "task.paused", "task.resumed", "task.completed", "task.seeding_finished",
	"task.moved", "task.failed", "task.likely_dead", "task.removed", "task.merged", "task.source_switched", "account.expiring",
	"queue.idle", "disk.low", "schedule.changed", "engine.down", "engine.up",
	"security.token_created", "security.token_rejected",
}

// DefaultEvents are selected for a new channel when none are given.
var DefaultEvents = []string{"task.completed", "task.failed", "disk.low"}

var modeNames = map[string]string{"full": "full speed", "limited": "limited speed", "off": "paused"}

// modeName names a schedule mode in lang (an unknown one as it is).
func modeName(lang, mode string) string {
	if k := modeNames[mode]; k != "" {
		return tr(lang, k)
	}
	return mode
}

// Title is the one-line headline of an event.
func Title(lang string, e core.Event) string {
	name := ""
	if e.Task != nil {
		name = e.Task.Name
		if name == "" {
			name = e.Task.ID
		}
	}
	str := func(k string) string {
		if e.Data == nil {
			return ""
		}
		if v, ok := e.Data[k].(string); ok {
			return v
		}
		return ""
	}
	switch e.Type {
	case "task.added":
		return tr(lang, "Added: {0}", name)
	case "task.started":
		return tr(lang, "Download started: {0}", name)
	case "task.paused":
		return tr(lang, "Paused: {0}", name)
	case "task.resumed":
		return tr(lang, "Resumed: {0}", name)
	case "task.completed":
		return tr(lang, "Download complete: {0}", name)
	case "task.seeding_finished":
		return tr(lang, "Seeding finished: {0}", name)
	case "task.moved":
		return tr(lang, "Moved: {0}", name)
	case "task.failed":
		return tr(lang, "Download failed: {0}", name)
	case "task.likely_dead":
		return tr(lang, "Probably no longer shared: {0}", name)
	case "task.removed":
		return tr(lang, "Deleted: {0}", name)
	case "task.merged":
		return tr(lang, "Sources merged: {0}", name)
	case "task.source_switched":
		return tr(lang, "Source switched: {0}", name)
	case "account.expiring":
		return tr(lang, "A site account is about to expire or has run out of traffic")
	case "queue.idle":
		return tr(lang, "All downloads have finished")
	case "disk.low":
		return tr(lang, "Low on free space: {0}", str("folder"))
	case "schedule.changed":
		return tr(lang, "Schedule switched to {0}", modeName(lang, str("mode")))
	case "engine.down":
		return tr(lang, "Download engine not responding: {0}", str("engine"))
	case "engine.up":
		return tr(lang, "Download engine recovered: {0}", str("engine"))
	case "security.token_created":
		return tr(lang, "Access token created: {0}", str("name"))
	case "security.token_rejected":
		return tr(lang, "Rejected an invalid access token ({0})", str("ip"))
	case "notify.disabled":
		return tr(lang, "Notification channel disabled: {0}", str("channel"))
	case "test":
		return tr(lang, "Download Center test message")
	}
	if name != "" {
		return tr(lang, "{0}: {1}", e.Type, name)
	}
	return e.Type
}

// Body is the detail text of an event in lang (may be empty).
func Body(lang string, e core.Event) string {
	var lines []string
	if e.Task != nil {
		took := e.Type == "task.completed" && e.Task.Duration > 0
		switch {
		case e.Task.Size > 0 && took:
			lines = append(lines, tr(lang, "{0}, took {1}", SizeH(e.Task.Size), DurationH(lang, e.Task.Duration)))
		case e.Task.Size > 0:
			lines = append(lines, SizeH(e.Task.Size))
		case took:
			lines = append(lines, tr(lang, "Took {0}", DurationH(lang, e.Task.Duration)))
		}
		if e.Task.Folder != "" && (e.Type == "task.completed" || e.Type == "task.moved" || e.Type == "task.seeding_finished") {
			lines = append(lines, tr(lang, "Location: {0}", e.Task.Folder))
		}
	}
	if e.Type == "task.failed" && e.Data != nil {
		if er, ok := e.Data["error"].(map[string]any); ok {
			if msg, ok := er["message"].(string); ok && msg != "" {
				lines = append(lines, msgIn(lang, msg))
			}
		}
	}
	if e.Type == "task.likely_dead" && e.Data != nil {
		lines = append(lines, likelyDeadBody(lang, e.Data)...)
	}
	if e.Type == "disk.low" && e.Data != nil {
		if f, ok := toInt(e.Data["free"]); ok && f >= 0 {
			lines = append(lines, tr(lang, "{0} free; the tasks downloading here are paused", SizeH(f)))
		}
	}
	if e.Owner != "" && e.Task != nil {
		lines = append(lines, tr(lang, "Owner: {0}", e.Owner))
	}
	if e.Type == "notify.disabled" && e.Data != nil {
		if m, ok := e.Data["error"].(string); ok && m != "" {
			lines = append(lines, tr(lang, "Sending failed 20 times in a row. The last error: {0}", msgIn(lang, m)))
		}
	}
	if e.Type == "test" {
		lines = append(lines, tr(lang, "This channel is set up correctly."))
	}
	return strings.Join(lines, "\n")
}

// Text is Title plus Body.
func Text(lang string, e core.Event) string {
	b := Body(lang, e)
	if b == "" {
		return Title(lang, e)
	}
	return Title(lang, e) + "\n" + b
}

func toInt(v any) (int64, bool) {
	switch n := v.(type) {
	case float64:
		return int64(n), true
	case int64:
		return n, true
	case int:
		return int64(n), true
	case json.Number:
		i, err := n.Int64()
		return i, err == nil
	}
	return 0, false
}

// SizeH formats bytes with 1024 steps.
func SizeH(b int64) string {
	if b < 1024 {
		return fmt.Sprintf("%d B", b)
	}
	units := []string{"KB", "MB", "GB", "TB", "PB"}
	f := float64(b) / 1024
	i := 0
	for f >= 1024 && i < len(units)-1 {
		f /= 1024
		i++
	}
	if f >= 100 {
		return fmt.Sprintf("%.0f %s", f, units[i])
	}
	return fmt.Sprintf("%.1f %s", f, units[i])
}

// SpeedH formats bytes/s.
func SpeedH(b int64) string {
	if b <= 0 {
		return "0 KB/s"
	}
	return SizeH(b) + "/s"
}

// DurationH formats seconds in lang.
func DurationH(lang string, s int64) string {
	n := func(v int64) string { return strconv.FormatInt(v, 10) }
	if s < 60 {
		return tr(lang, "{0} sec", n(s))
	}
	if s < 3600 {
		return tr(lang, "{0} min {1} sec", n(s/60), n(s%60))
	}
	if s < 86400 {
		return tr(lang, "{0} hr {1} min", n(s/3600), n((s%3600)/60))
	}
	return tr(lang, "{0} days {1} hr", n(s/86400), n((s%86400)/3600))
}

// --- templates ({{event.title}}, {{task.size_h}}, {{fields.url}} ...) ---

var tplRe = regexp.MustCompile(`\{\{\s*([a-zA-Z0-9_.]+)\s*\}\}`)

// Vars are the values a template can reference.
type Vars map[string]string

// EventVars builds the template variables of an event, its texts in lang.
func EventVars(lang string, e core.Event, uiURL string, fields map[string]string) Vars {
	v := Vars{
		"event.id":    strconv.FormatInt(e.ID, 10),
		"event.type":  e.Type,
		"event.time":  e.Time,
		"event.title": Title(lang, e),
		"event.body":  Body(lang, e),
		"event.text":  Text(lang, e),
		"owner":       e.Owner,
		"nas.name":    qts.Hostname(),
		"ui_url":      uiURL,
	}
	if e.Task != nil {
		v["task.id"] = e.Task.ID
		v["task.name"] = e.Task.Name
		v["task.kind"] = e.Task.Kind
		v["task.size"] = strconv.FormatInt(e.Task.Size, 10)
		v["task.size_h"] = SizeH(e.Task.Size)
		v["task.folder"] = e.Task.Folder
		v["task.duration_s"] = strconv.FormatInt(e.Task.Duration, 10)
		v["task.duration"] = v["task.duration_s"]
		v["task.duration_h"] = DurationH(lang, e.Task.Duration)
	}
	for k, val := range e.Data {
		switch x := val.(type) {
		case string:
			v["event.data."+k] = x
		case float64, int64, int, bool:
			v["event.data."+k] = fmt.Sprint(x)
		}
	}
	for k, val := range fields {
		v["fields."+k] = val
	}
	return v
}

// Render substitutes {{name}} placeholders. enc encodes values (nil = raw);
// fields.* are never encoded (they are the configured base values such as
// the target URL). Unknown names become empty.
func Render(tpl string, v Vars, enc func(string) string) string {
	return tplRe.ReplaceAllStringFunc(tpl, func(m string) string {
		name := tplRe.FindStringSubmatch(m)[1]
		val := v[name]
		if enc != nil && !strings.HasPrefix(name, "fields.") {
			return enc(val)
		}
		return val
	})
}

// RenderURL renders a URL template with percent-encoded values.
func RenderURL(tpl string, v Vars) string { return Render(tpl, v, url.QueryEscape) }

// RenderHeader renders a header value (no line breaks).
func RenderHeader(tpl string, v Vars) string {
	return strings.NewReplacer("\r", " ", "\n", " ").Replace(Render(tpl, v, nil))
}

// RenderJSON renders every string inside a JSON value; the result is then
// marshalled, so substituted values are JSON-escaped.
func RenderJSON(body any, v Vars) any {
	switch b := body.(type) {
	case string:
		return Render(b, v, nil)
	case map[string]any:
		out := map[string]any{}
		for k, x := range b {
			out[k] = RenderJSON(x, v)
		}
		return out
	case []any:
		out := make([]any, len(b))
		for i, x := range b {
			out[i] = RenderJSON(x, v)
		}
		return out
	}
	return body
}

// likelyDeadBody explains why a torrent has probably stopped being shared.
func likelyDeadBody(lang string, d map[string]any) []string {
	var lines []string
	if secs, ok := toInt(d["waiting_secs"]); ok && secs > 0 {
		if ever, _ := d["ever_connected"].(bool); ever {
			lines = append(lines, tr(lang, "Waited {0}; it was connected to someone before", DurationH(lang, secs)))
		} else {
			lines = append(lines, tr(lang, "Waited {0}; it has not connected to anyone since it was added", DurationH(lang, secs)))
		}
	}
	switch d["reason"] {
	case "unregistered":
		lines = append(lines, tr(lang, "A tracker reports that this torrent no longer exists"))
	case "no_seeders":
		lines = append(lines, tr(lang, "No tracker reports a complete source"))
	case "incomplete":
		lines = append(lines, tr(lang, "The users connected so far do not have the complete files between them"))
	}
	lines = append(lines, tr(lang, "Download Center never deletes it by itself; decide whether to keep it"))
	return lines
}
