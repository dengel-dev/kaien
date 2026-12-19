#!/usr/bin/env python3
"""Replay the released Kaien idle footprint evidence."""
import argparse
import json
from pathlib import Path
from statistics import median

PHASES=('docker-only','controller-idle','one-app-idle')
def bounds(samples):
    return {'median':round(median(samples),2),'min':round(min(samples),2),'max':round(max(samples),2)}
def report(root):
    results={}
    for phase in PHASES:
        rows=[json.loads(line) for line in (root/(phase+'.jsonl')).read_text().splitlines()]
        assert len(rows)==90 and all(r['phase']==phase.replace('-','_') for r in rows),phase
        assert [sum(r['trial']==trial for r in rows) for trial in (1,2,3)]==[30]*3,phase
        expected=phase!='docker-only'
        assert all((r['controller'] is not None)==expected for r in rows),phase
        summary={'samples':len(rows),'guest_used_mib':bounds([r['guest_used_kib']/1024 for r in rows])}
        summary['docker_pss_mib']=bounds([sum(p['pss_kib'] for p in r['docker']['processes'])/1024 for r in rows])
        summary['containerd_pss_mib']=bounds([sum(p['pss_kib'] for p in r['containerd']['processes'])/1024 for r in rows])
        if expected:
            assert len({r['controller']['main']['pid'] for r in rows})==1,phase
            assert all(len(r['controller']['processes'])==1 for r in rows),phase
            summary['controller_pss_mib']=bounds([r['controller']['main']['pss_kib']/1024 for r in rows])
            summary['controller_rss_mib']=bounds([r['controller']['main']['rss_kib']/1024 for r in rows])
            summary['controller_cgroup_mib']=bounds([r['controller']['cgroup_bytes']/1048576 for r in rows])
            summary['controller_trial_medians_pss_mib']=[round(median([r['controller']['main']['pss_kib']/1024 for r in rows if r['trial']==t]),2) for t in (1,2,3)]
        results[phase]=summary
    assert (root/'app-https.txt').read_text().splitlines()==['<title>Welcome to nginx!</title>']*2
    assert 'kaien 0.10.0' in (root/'environment.txt').read_text()
    return results
if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('evidence',type=Path)
    args=parser.parse_args()
    print(json.dumps(report(args.evidence),indent=2,sort_keys=True))
