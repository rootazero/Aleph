"""Compare the real command_text functions side by side without rebuilding the server."""
from pathlib import Path
import subprocess
import tempfile

SRC = 'src/sandbox/command_policy/mod.rs'
BASE = '3bd72ddd2bbb1a84bc7f47ab32f2ac0ab5e7f110'

def extract(name, text):
    block = text[text.index('pub fn command_text('):text.index('/// Use the ordinary command-text projection')]
    return f'mod {name} {{ use super::*;\n{block}\n}}'

PROGRAM = '''
use std::{hint::black_box, time::Instant};
struct SandboxCommand {program:String, args:Vec<String>, stdin:Option<Vec<u8>>}
const MAX_COMMAND_TEXT_BYTES:usize = 512*1024;
fn main() {
    println!("load,round,version,ns_per_call,len,capacity");
    for (case,size,n) in [("short",16,10000),("large",4*1024*1024,16)] {
        let c = SandboxCommand{program:"bash".into(), args:vec!["-c".into(),"a".repeat(size)],stdin:None};
        let projs=[("old",old::command_text as fn(&SandboxCommand)->String),("new",new::command_text)];
        assert_eq!(old::command_text(&c),new::command_text(&c));
        for round in 0..35 {
            for i in 0..2 {
                let (version,f)=projs[(i+round)%2];
                let sample=f(&c);
                let start=Instant::now();
                for _ in 0..n {black_box(f(black_box(&c)));}
                println!("{case},{round},{version},{},{},{}",start.elapsed().as_nanos()/n,sample.len(),sample.capacity());
            }
        }
    }
}
'''
with tempfile.TemporaryDirectory() as tmp:
    p = Path(tmp)/'compare.rs'
    before = subprocess.check_output(['git','show',f'{BASE}:{SRC}'], text=True)
    p.write_text(PROGRAM + extract('old', before) + extract('new', Path(SRC).read_text()))
    subprocess.run(['rustc','--edition=2021','-O',str(p),'-o',str(p.with_suffix(''))],check=True)
    subprocess.run([str(p.with_suffix(''))],check=True)
