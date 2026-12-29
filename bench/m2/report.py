"""Render an offline report with no external files or third-party dependencies."""
import argparse
import json
from pathlib import Path

from analyze import MIB, analyze, load, require


def render(folder, natural=None):
    baseline = load(folder/"manifest.json")
    require(baseline["stage"] == "both", "use a complete control and mixed run")
    summary, trials, cycles = analyze(folder)
    comparison=""
    headline = f"Free-page reporting and the 768 MiB burst · {summary['savings_pct']:.1f}% mean savings"
    if natural:
        other = load(natural/"manifest.json")
        require(other["stage"] == "natural", "expected a coding-only run")
        for key in ("cli","image","firecracker","jailer","cycles","config","kernel","interval_ms",
                    "limit_mib","thp","tools","ram"):
            require(baseline[key]==other[key], f"{key} changed between runs")
        paired,extra,_=analyze(natural)
        trials.update(extra)
        headline = (f"Mean memory savings with reporting · {paired['savings_pct']:.2f}% for coding "
                    f"and {summary['savings_pct']:.1f}% with a 768 MiB burst")
        sa,sb=paired["arms"]["A"],paired["arms"]["B"]
        comparison=f"""<section><h2>What happens without the 768 MiB allocation?</h2>
<p>In two additional runs we kept the original command times and removed only the burst. Mean charge was
<b>{sa['mean_mib']:,.1f} MiB</b> for stock and <b>{sb['mean_mib']:,.1f} MiB</b> with reporting.
That is a difference of {paired['mean_saved_mib']:.1f} MiB ({paired['savings_pct']:.2f}%).</p>
<small>Each arm ran {sa['commands']} commands. Select a natural run in the timeline to see the coding workload alone.</small></section>"""
    a,b = [summary["arms"][k] for k in ("A","B")]
    series={}
    for name,pair in trials.items():
        series[name]={}
        for key,(row,commands,samples) in pair.items():
            series[name][key]={
                "points":[[round(r["t_ns"]/1e9,3)]+
                          [round(r[k]/MIB,2) if k in r else None for k in
                           ("charge","anon","file","pss","available")] for r in samples],
                "work":[[round(c["start_ns"]/1e9,3),round(c["end_ns"]/1e9,3),
                         c["step"]["tool"]] for c in commands],
                "avg":round(row["mean_mib"],1)}
    toolrows="".join(f'<tr><td>{name}</td><td>{v["n"]}</td><td>{v["median_ms"]:,.1f}</td>'
                     f'<td>{b["tools"][name]["median_ms"]:,.1f}</td></tr>'
                     for name,v in a["tools"].items())
    controls="".join(f'<tr><td>{r["trial"]} · {r["arm"]}</td><td>{r["peak_mib"]:,.1f}</td>'
                     f'<td>{r["tail_mib"]:,.1f}</td><td>{r["tail_available_mib"]:,.1f}</td></tr>'
                     for r in summary["controls"])
    memory="".join(f'<tr><td>{label}</td><td>{a[key]:,.1f}</td><td>{b[key]:,.1f}</td></tr>'
                   for key,label in [("mean_mib","Mean charge"),("peak_mib","Mean sampled peak"),
                   ("tail_mib","Final 5 seconds"),("pss_mib","Mean VMM PSS"),("anon_mib","Anonymous"),
                   ("file_mib","File cache"),("kernel_mib","Kernel")])
    html="""<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>PageRoost · M2 memory measurements</title>
<style>
*{box-sizing:border-box}body{margin:0;background:#f5f6f4;color:#142f35;font:16px/1.55 system-ui,sans-serif;font-variant-numeric:tabular-nums}
main{max-width:1050px;margin:auto;padding:42px 4% 80px}
header{letter-spacing:.12em;font-size:13px;font-weight:750;text-transform:uppercase;border-bottom:2px solid #16333b;padding-bottom:14px}
h1{font-size:clamp(30px,4vw,51px);line-height:1.09;letter-spacing:-.04em;max-width:850px;margin:32px 0 15px}
p{max-width:800px;color:#455e60}h2{font-size:21px;margin:4px 0 14px;letter-spacing:-.02em}
section{padding:22px;margin-top:18px;background:white;border:1px solid #d8e1dc;border-radius:12px}
.grid{display:grid;grid-template-columns:1fr 1fr;gap:16px}
label{font-size:14px}select{padding:7px 10px;background:white;color:#16333b;border:1px solid #aac0bc;border-radius:5px;font:inherit}
#tools,#legend{display:flex;gap:15px;flex-wrap:wrap;align-items:center;margin-bottom:8px}
#legend{font-size:15px;font-weight:650}svg{display:block;width:100%;height:auto}
#readout{min-height:30px;background:#eff4f1;padding:8px 12px;border-radius:6px}
table{width:100%;font-size:14px;border-collapse:collapse}
td,th{text-align:right;padding:8px 3px;border-bottom:1px solid #e4eae6}td:first-child,th:first-child{text-align:left}
small{display:block;color:#55676a;margin-top:13px}
@media(max-width:720px){.grid{grid-template-columns:1fr}main{padding:20px 3%}section{padding:12px}}
</style><main><header>PageRoost &nbsp; / &nbsp; M2 &nbsp; / &nbsp; WSL2 pilot</header>"""
    html+=f"""<h1>{headline}</h1>
<p>Across four paired runs with the burst, the host charged an average of <b>{a['mean_mib']:,.0f} MiB</b> per stock session
and <b>{b['mean_mib']:,.0f} MiB</b> with reporting. Each arm completed {a['commands']} verified commands.
Both used the same unmodified Firecracker v1.19.0 and a 2 GiB Linux guest.</p>
<section><h2>Memory over time</h2>
<div id="tools"><label>Run <select id="trial"></select></label>
<label>Metric <select id="metric"><option>Host charge</option><option>Anonymous</option><option>File cache</option>
<option>VMM PSS</option><option>Guest available</option></select></label></div>
<div id="legend"></div>
<svg viewBox="0 0 900 355" role="img" aria-label="Measured memory in MiB over the selected run" id="plot"></svg>
<div id="readout"></div><small>Move across the chart to read the samples. Shaded intervals mark the temporary 768 MiB allocation.
Each coding cycle lasts 60 seconds. The two guests swap slots for the repeat of each seed.</small></section>
{comparison}
<div class="grid"><section><h2>Burst workload · MiB</h2><table>
<tr><th>Metric</th><th>Stock</th><th>Reporting</th></tr>{memory}</table>
<small>Host charge includes supervisor, VMM, private image cache and kernel memory. VMM PSS counts memory mapped by Firecracker, including a proportional share of shared pages.</small></section>
<section><h2>Median latency · ms</h2><table>
<tr><th>Tool</th><th>n / arm</th><th>Stock</th><th>Reporting</th></tr>{toolrows}</table>
<small>Scheduled arrival to verified response. The pooled p95 was {a['p95_ms']:.1f} ms for A and {b['p95_ms']:.1f} ms for B. Sample counts are too small for tail-latency conclusions.</small></section></div>
<section><h2>Release controls · MiB</h2><table><tr><th>Run and arm</th><th>Peak charge</th><th>Final charge</th><th>Guest available</th></tr>{controls}</table>
<p>Each guest touched 768 MiB, held it for five seconds and released it. The final columns average the last five seconds. The guest saw free memory in every case. Only B reported eligible pages back to the host.</p></section>
<p><b>Scope</b> · Two simultaneous guests on one WSL2 host. Each coding run covered {cycles} measured cycle(s) after a warm build and search. Results include a synthetic allocation alongside real compilation, grep and tests. These measurements do not establish fleet capacity or an adaptive-policy improvement.</p>
</main><script>const data={json.dumps(series,separators=(',',':'))};"""
    html+="""
const el=id=>document.getElementById(id), trial=el('trial'),metric=el('metric'),plot=el('plot');
const colors={A:'#344fa2',B:'#027a62',B0:'#bc5717'},labels={A:'Stock',B:'Reporting',B0:'Balloon only'};
Object.keys(data).forEach(n=>trial.add(new Option(n,n)));trial.value='coding-5-ab';
function draw(){
 const run=data[trial.value],keys=Object.keys(run).sort(),idx=metric.selectedIndex+1;
 const end=Math.round(run[keys[0]].points.at(-1)[0]),x=t=>68+t*810/end,y=m=>303-m*263/2100;
 let svg='<g font-family="system-ui" fill="#546973" font-size="15"><text x="7" y="19">MiB</text>';
 for(let i=0;i<=2000;i+=500)svg+='<path d="M68 '+y(i)+'H878" stroke="#dee6e2"/><text x="57" y="'+(y(i)+5)+'" text-anchor="end">'+i+'</text>';
 for(let i=0;i<=6;i++)svg+='<text text-anchor="middle" x="'+x(i*end/6)+'" y="334">'+(i*end/6)+'s</text>';
 el('legend').innerHTML=keys.map(k=>'<span style="color:'+colors[k]+'">'+k+' · '+labels[k]+'</span>').join('');
 for(const k of keys){
   const pts=run[k].points.filter(p=>p[idx]!=null);
   for(const [a,b,t] of run[k].work)if(t==='burst'||t==='hold')svg+='<rect x="'+x(a)+'" y="40" width="'+(x(b)-x(a))+'" height="263" fill="#bfa053" opacity=".11"/>';
   svg+='<polyline fill="none" stroke-width="3" stroke="'+colors[k]+'" points="'+pts.map(p=>x(p[0])+','+y(p[idx])).join(' ')+'"/>';
 }
 plot.innerHTML=svg+'<path id="marker" stroke="#708786" stroke-dasharray="4 4" d="M0 35V303"/></g>';
 function show(t){
   el('marker').setAttribute('transform','translate('+x(t)+' 0)');
   el('readout').textContent=t.toFixed(1)+' s    ·    '+keys.map(k=>{
     const v=run[k].points.filter(p=>p[idx]!=null).reduce((a,b)=>Math.abs(a[0]-t)<Math.abs(b[0]-t)?a:b);
     return k+'   '+v[idx].toFixed(1)+' MiB';
   }).join('    ·    ');
 }
 show(end-2);plot.onpointermove=e=>show(Math.max(0,Math.min(end,((e.clientX-plot.getBoundingClientRect().left)*900/plot.clientWidth-68)*end/810)));
}
trial.onchange=metric.onchange=draw;draw();
</script></html>"""
    (folder/"report.html").write_text(html,encoding="utf8")


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder",type=Path)
    parser.add_argument("--natural",type=Path)
    args=parser.parse_args()
    render(args.folder,args.natural)
