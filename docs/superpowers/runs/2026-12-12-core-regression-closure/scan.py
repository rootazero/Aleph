import pathlib,sys,subprocess as sp,time,statistics as st,re,csv
sys.path.insert(0,'scripts')
from check_core_regressions import required_names
p=pathlib.Path('target/evidence').resolve(); names=sorted(required_names('provider','macOS')); assert len(names)==10
bins=[pathlib.Path((p/f'scan-{k}-bin.txt').read_text().strip()) for k in ('base','new')]; roots=[pathlib.Path(sys.argv[1]).resolve(),pathlib.Path.cwd()]; rows=[]
for i in range(11):
 for j in ([0,1] if i%2 else [1,0]):
  start=time.perf_counter_ns(); proc=sp.run([bins[j],'--test-threads=1','--exact',*names],cwd=roots[j],capture_output=True,text=True); elapsed=time.perf_counter_ns()-start
  (p/f'scan-{i}-{j}.log').write_text(proc.stdout+proc.stderr)
  passed=re.findall(r'^test ([^ ]+) [.][.][.] ok$',proc.stdout,re.M); assert not proc.returncode and sorted(passed)==names,(proc.returncode,proc.stdout[-800:])
  if i: rows.append([i,'candidate' if j else 'base',elapsed,len(passed),proc.returncode])
with (p/'scan.csv').open('w') as out:
 w=csv.writer(out,lineterminator='\n'); w.writerow(['round','version','wall_ns','passed','exit']); w.writerows(rows)
for k in ('base','candidate'):
 v=sorted(n/1e6 for _,key,n,*_ in rows if key==k);print(k,st.median(v),max(v))