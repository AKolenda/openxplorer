// SPDX-License-Identifier: AGPL-3.0-only
import type {ReactNode} from 'react';
import {site} from '../lib/site';
import {Icon} from './icons';
/** OpenXplorer's own measured times, as native/tools/bench.py writes them
 *  with --json. Never add numbers for other file managers here: only what
 *  bench.py measured. */
export interface BenchmarkResult{id:string;group:string;label:string;fixture:string;median_ms:number;p95_ms:number;runs_ms:number[];peak_rss_mib:number}
export interface Benchmarks{
 schema:number;date:string;version:string;
 commit:{sha:string;short:string;modified:boolean};
 command:string;quick:boolean;
 machine:{cpu:string;logical_cpus:number;memory_gib:number;os:string;kernel:string;gtk:string;filesystem:string;virtualization:string;display:string};
 method:{warmup_runs:number;timed_runs:number;load_average:{before:number;after:number;logical_cpus:number};statistics:string;notes:string[]};
 results:BenchmarkResult[];
}
/** The results the cards lead with, in order. */
const HEADLINES=['startup-painted','open-100000','copy-small','search-index-100000'];
const BUILD='cargo build --release --locked --manifest-path native/Cargo.toml \\\n    -p ox-app --bin openxplorer-native -p ox-core --bin ox-bench\n';
/** A duration for people: 0.42 ms, 8.4 ms, 412 ms, 1.24 s. */
export function duration(ms:number){
 if(ms<1)return ms.toFixed(2)+' ms';
 if(ms<10)return ms.toFixed(1)+' ms';
 if(ms<1000)return Math.round(ms)+' ms';
 return (ms/1000).toFixed(ms<10000?2:1)+' s';
}
const memory=(mib:number)=>Math.round(mib)+' MiB';
function Card({result}:{result:BenchmarkResult}){
 return <article className="perf-card">
  <span className="perf-card-group">{result.group}</span>
  <h3>{result.label}</h3>
  <p className="perf-value"><data value={result.median_ms}>{duration(result.median_ms)}</data><span>median</span></p>
  <p className="perf-card-meta">95th percentile {duration(result.p95_ms)} · peak memory {memory(result.peak_rss_mib)}</p>
  <p className="perf-card-fixture">{result.fixture}</p>
 </article>;
}
function Table({benchmarks}:{benchmarks:Benchmarks}){
 const groups=[...new Set(benchmarks.results.map(r=>r.group))];
 return <div className="perf-table-wrap" role="region" aria-labelledby="perf-table-caption" tabIndex={0}><table className="perf-table">
  <caption id="perf-table-caption">Every result, {benchmarks.method.timed_runs} timed runs each</caption>
  <thead><tr><th scope="col">What was timed</th><th scope="col" className="perf-fixture">Files used</th><th scope="col" className="num">Median</th><th scope="col" className="num">95th percentile</th><th scope="col" className="num">Peak memory</th></tr></thead>
  {groups.map(group=><tbody key={group}>
   <tr className="perf-group"><th scope="rowgroup" colSpan={5}>{group}</th></tr>
   {benchmarks.results.filter(r=>r.group===group).map(r=><tr key={r.id}>
    <th scope="row">{r.label}<span className="perf-fixture-inline">{r.fixture}</span></th>
    <td className="perf-fixture">{r.fixture}</td>
    <td className="num">{duration(r.median_ms)}</td>
    <td className="num">{duration(r.p95_ms)}</td>
    <td className="num">{memory(r.peak_rss_mib)}</td>
   </tr>)}
  </tbody>)}
 </table></div>;
}
function Machine({benchmarks}:{benchmarks:Benchmarks}){
 const m=benchmarks.machine,load=benchmarks.method.load_average,commit=benchmarks.commit;
 const rows:[string,ReactNode][]=[
  ['Processor',`${m.cpu}, ${m.logical_cpus} logical CPUs`],
  ['Memory',`${m.memory_gib} GiB`],
  ['System',`${m.os}, Linux ${m.kernel}`],
  ['GTK',m.gtk],
  ['File system',m.filesystem==='tmpfs'?'tmpfs (in memory), so the times show OpenXplorer’s own work rather than a disk’s':m.filesystem],
  ['Virtualization',m.virtualization==='none'?'None':m.virtualization],
  ['Display',m.display],
  ['Other work running',`Load average ${load.before} before and ${load.after} after, on ${load.logical_cpus} logical CPUs`],
  ['Build',<>OpenXplorer {benchmarks.version}, commit <a href={`${site.repository}/commit/${commit.sha}`}><code>{commit.short}</code></a>{commit.modified&&' with local changes'}</>],
  ['Measured',`${benchmarks.date}, ${benchmarks.method.warmup_runs} warm-up and ${benchmarks.method.timed_runs} timed runs of each`],
 ];
 return <dl className="perf-specs">{rows.map(([term,value])=><div key={term}><dt>{term}</dt><dd>{value}</dd></div>)}</dl>;
}
/** The Performance section of the home page, from bench.py's results. */
export function Performance({benchmarks}:{benchmarks:Benchmarks}){
 const headlines=HEADLINES.map(id=>benchmarks.results.find(r=>r.id===id)).filter((r):r is BenchmarkResult=>Boolean(r));
 return <section className="performance wrap" id="performance" aria-labelledby="performance-title">
  <div className="section-intro"><h2 id="performance-title">Measured, not promised.<br/>Check it on your own PC.</h2><p>These are OpenXplorer’s own times, taken by <code>native/tools/bench.py</code> in a private session, on synthetic files it makes itself. Run the same command to see what your computer does. No other file manager is measured here.</p></div>
  <div className="perf-cards">{headlines.map(r=><Card key={r.id} result={r}/>)}</div>
  <Table benchmarks={benchmarks}/>
  <div className="perf-footer">
   <div><h3>The machine</h3><Machine benchmarks={benchmarks}/></div>
   <div><h3>Run it yourself</h3><p>Build the app and the benchmark, then run it from the repository. It makes its own files in a private home folder and never touches yours.</p>
    <div className="code-block"><div className="code-heading"><span><Icon name="terminal" size={13}/> Terminal</span><button data-copy-code="" aria-label="Copy the benchmark commands"><Icon name="copy" size={14}/><span>Copy</span></button></div><pre><code>{BUILD+benchmarks.command}</code></pre></div>
    <ul className="perf-notes">{benchmarks.method.notes.map(note=><li key={note}>{note}</li>)}<li>{benchmarks.method.statistics}</li></ul>
   </div>
  </div>
 </section>;
}
