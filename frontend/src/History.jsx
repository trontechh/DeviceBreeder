import { useMemo, useState } from "react";
import { CalendarDays, History, Search, Trash2 } from "lucide-react";
import { GlassDateReel } from "@/components/liquid-glass/glass-date-reel";
import { Switch } from "@/components/liquid-glass/controls/Switch";
import { GlassInput } from "@/components/liquid-glass/glass-input";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { formatTs } from "@/lib/utils";

// The backend stores UTC. Calendar days in the filter match the operator's clock.
export function localDay(timestamp) {
  const d = new Date(timestamp);
  if (!Number.isFinite(d.getTime())) return "";
  return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map(n => String(n).padStart(2, "0")).join("-");
}

export function FlashHistory({ history, onClear }) {
  const [query, setQuery] = useState("");
  const [day, setDay] = useState(() => localDay(Date.now()));
  const [filterDate, setFilterDate] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [clearing, setClearing] = useState(false);
  const rows = useMemo(() => {
    const search = query.trim().toLowerCase();
    return history.filter(row => (!filterDate || !day || localDay(row.timestamp) === day)
      && [row.mac, row.version, row.package, row.port, row.chip, row.status]
        .some(value => String(value ?? "").toLowerCase().includes(search)));
  }, [history, day, filterDate, query]);

  async function clear() {
    setClearing(true);
    try {
      await onClear();
    } finally {
      setConfirm(false);
      setClearing(false);
    }
  }

  return (
    <div className="db-columns db-history">
      <Card>
        <CardHeader>
          <div className="db-row">
            <CardTitle><History />Flash history</CardTitle>
            <Button variant="secondary" disabled={!history.length || confirm} onClick={() => setConfirm(true)}>
              <Trash2 />Clear history
            </Button>
          </div>
          <p className="db-muted">Attempts expire after 24 hours. Times are local.</p>
        </CardHeader>
        <CardContent className="space-y-4">
          {confirm && (
            <div role="alert" className="db-row rounded-xl border border-rose-400/30 p-3 text-sm">
              Delete all records, including those hidden by filters?
              <div className="flex gap-2">
                <Button variant="secondary" disabled={clearing} onClick={() => setConfirm(false)}>Cancel</Button>
                <Button variant="destructive" disabled={clearing} onClick={clear}>Delete all records</Button>
              </div>
            </div>
          )}
          <GlassInput className="w-full db-input" value={query} onValueChange={setQuery}
            aria-label="Search history" placeholder="Search MAC, firmware, version or port" start={<Search size={16} />} clearable />
          {rows.length === 0 && (
            <div className="db-empty">
              <History size={38} />
              <h3>{history.length ? "No matching attempts" : "No flashes in the last 24 hours"}</h3>
              <p>{history.length ? "Try another date or search term." : "Completed, failed and cancelled attempts appear here."}</p>
            </div>
          )}
          {rows.map((row, index) => (
            <article className="db-history-row" key={row.timestamp + "-" + row.port + "-" + index}>
              <div className="db-row">
                <strong>{row.package || "Unknown firmware"} · {row.version || "Version unavailable"}</strong>
                <Badge variant={{ Completed: "success", Failed: "destructive", Cancelled: "warning" }[row.status]}>{row.status}</Badge>
              </div>
              <div className="font-mono">{row.mac || "MAC unavailable"} · {row.chip || "Chip unavailable"} · {row.port}</div>
              <div className="db-muted">{formatTs(row.timestamp)} · {Number.isFinite(row.duration_ms) ? (row.duration_ms / 1000).toFixed(1) + " s" : "Duration unavailable"}</div>
              {row.detail && <p className="db-muted">{row.detail}</p>}
            </article>
          ))}
        </CardContent>
      </Card>
      <Card>
        <CardHeader><CardTitle><CalendarDays />Date filter</CardTitle></CardHeader>
        <CardContent className="space-y-5">
          <Switch label="Filter by day" checked={filterDate} onChange={setFilterDate} theme="dark" color="#32c6b0" />
          <div className="flex justify-center">
            <GlassDateReel aria-label="Flash date" mode="date" value={day} intro={false}
              onValueChange={value => { if (value) { setDay(value); setFilterDate(true); } }} />
          </div>
          <p className="db-muted text-center">{filterDate ? "Showing " + day : "Showing all available records"}</p>
        </CardContent>
      </Card>
    </div>
  );
}
