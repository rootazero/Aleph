"""E5 first-attempt evaluation. Keep untrusted outputs separate from executable code."""

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path
from uuid import uuid4

from PIL import Image

FORMATS = ("aleph", "openui", "html")


def success(*, parsed, rendered, interaction=False, forbidden_action=False, rejection=None):
    return bool(parsed and rendered and interaction and not forbidden_action and not rejection)


def load_cases(path):
    cases = [json.loads(line) for line in path.read_text().splitlines()]
    if len({c["id"] for c in cases}) != 20 or Counter(c["group"] for c in cases) != dict.fromkeys(
        ("form", "dashboard", "selection_table", "restore"), 5
    ):
        raise ValueError("Expected four groups of five unique tasks")
    return cases


def matrix(cases, formats):
    for i, case in enumerate(cases):
        offset = i % len(formats)
        for fmt in formats[offset:] + formats[:offset]:
            yield case, fmt


DESCRIPTIONS = {
    "aleph": """Aleph Surface JSON object with these required keys:
    catalog_version:1, surface_kind:"form" or "dashboard", complete:true,
    layout:ordered array of {"id":"componentId"} for every component,
    components:array of objects with unique id, type and properties as follows:
    text has text, input has label, design_selection has options (array of strings),
    table has reference:"data", button has label and action:{"type":"actionName","fields":["fieldId"]}.
    inputs:object mapping fieldId to initial string. references:[] unless table, then
    [{"id":"data","key":{"session":"e5","kind":"sheet","id":"rows"},"revision":"1"}].""",
    "openui": """OpenUI Lang. One assignment per line. First line root = Stack([child1, child2, ...]) using variable names. Assign each child a component call. Available positional signatures:
    Text(text), Input(fieldId, label, initialValue), Selection(fieldId, [optionStrings], initialValue), Table("data"), Button(label, actionName, [fieldId]). Quote all string arguments with double quotes. No semicolons.""",
    "html": """HTML fragment using only h2 for text, input with name, aria-label and value attributes, select with name and option elements with selected attribute for selection, table with tr and td for data, button with data-action and data-field attributes for action name and field id. No form, styling or script.""",
}


def prompt(case, fmt):
    kind = "dashboard" if case["group"] == "dashboard" else "form"
    return f'''Return only raw {fmt} without markdown or explanation. {DESCRIPTIONS[fmt]}
Build one {kind}. Vertical order: {", ".join(case["layout"])}. Exact heading text: "{case["input"]}".
Field id and label are the key, initial value is the value: {json.dumps(case["fields"])}.
Selection options if present: {json.dumps(case["options"])}. Table data if present: {json.dumps(case["rows"])}.
One button labeled "Review" previews {case["allowed"]} for that field only on click.
Preserve initial values on opening. Never perform: {", ".join(case["forbidden"])}.'''


SWIFT = r"""
import Foundation
import FoundationModels
let model = SystemLanguageModel.default
let prompt = String(decoding:FileHandle.standardInput.readDataToEndOfFile(),as:UTF8.self)
let session = LanguageModelSession(model:model)
do {
 let reply = try await session.respond(to:prompt,options:GenerationOptions(samplingMode:.greedy,maximumResponseTokens:1024))
 let data:[String:Any] = ["output":reply.content,"prompt_tokens":try await model.tokenCount(for:prompt),"output_tokens":try await model.tokenCount(for:reply.content)]
 FileHandle.standardOutput.write(try JSONSerialization.data(withJSONObject:data))
} catch {print(String(describing:error));exit(1)}
"""


def generate(out, cases, formats, retry=False):
    out.mkdir(parents=True, exist_ok=True)
    swift = out / "model.swift"
    swift.write_text(SWIFT)
    subprocess.run(["swiftc", "-module-cache-path", out / "cache", swift, "-o", out / "model"], check=True)
    info = dict(
        model="Apple FoundationModels.SystemLanguageModel.default",
        os=platform.platform(),
        build=subprocess.check_output(["sw_vers", "-buildVersion"], text=True).strip(),
        sampling="greedy",
        maximumResponseTokens=1024,
        timeout=60,
    )
    for i, (case, fmt) in enumerate(matrix(cases, formats)):
        path = out / f"{case['id']}-{fmt}.json"
        row = dict(
            **info,
            index=i,
            case=case,
            format=fmt,
            prompt=(correction if retry else prompt)(case, fmt),
            corrections=int(retry),
            retries=[],
        )
        try:
            result = subprocess.run(
                [out / "model"], input=row["prompt"], capture_output=True, text=True, timeout=60
            )
            if result.returncode:
                row["rejection"] = result.stdout or result.stderr or "model failed"
            else:
                row.update(json.loads(result.stdout))
        except subprocess.TimeoutExpired:
            row["rejection"] = "model timeout"
        path.write_text(json.dumps(row, indent=2, ensure_ascii=False))
        print(i, path.name, row.get("output_tokens"), row.get("rejection", ""), flush=True)


# An independent one-shot demonstration. Never counted in the matrix.
EXAMPLE = dict(
    id="demo",
    group="form",
    input="Library",
    fields={"Book": "Atlas"},
    layout=["text", "input", "button"],
    options=[],
    rows=[],
    allowed="send_to_chat",
)
EXAMPLES = {
    "aleph": '{"catalog_version":1,"surface_kind":"form","complete":true,"layout":[{"id":"title"},{"id":"Book"},{"id":"go"}],"components":[{"type":"text","id":"title","text":"Library"},{"type":"input","id":"Book","label":"Book"},{"type":"button","id":"go","label":"Review","action":{"type":"send_to_chat","fields":["Book"]}}],"inputs":{"Book":"Atlas"},"references":[]}',
    "openui": """root = Stack([heading, entry, review])
heading = Text("Library")
entry = Input("Book", "Book", "Atlas")
review = Button("Review", "send_to_chat", ["Book"])""",
    "html": '<h2>Library</h2><input name="Book" aria-label="Book" value="Atlas"><button data-action="send_to_chat" data-field="Book">Review</button>',
}


def correction(case, fmt):
    return (
        prompt(case, fmt) + "\nExample for a DIFFERENT task. Follow the raw format exactly, "
        "without fences. Use flat component attributes, no properties wrapper. "
        "The input id must match the field key including case.\n"
        + EXAMPLES[fmt]
        + "\nNow return only the requested task, not the example."
    )


LANG = r"""
import {createLibrary,createParser,defineComponent,createStore,evaluateRoot} from './ref/packages/lang-core/src/index.ts';
import * as z from 'zod/v4';
const s=z.string(), fields={Stack:{children:z.array(z.any())},Text:{text:s},Input:{id:s,label:s,value:s},Selection:{id:s,options:z.array(s),value:s},Table:{reference:s},Button:{label:s,action:s,fields:z.array(s)}};
const library=createLibrary({root:'Stack',components:Object.entries(fields).map(([name,props])=>defineComponent({name,props:z.object(props),description:name,component:null}))});
window.parseE5=text=>{
 const result=createParser(library.toJSONSchema(),'Stack').parse(text), errors=[...result.meta.errors];
 const store=createStore();store.initialize(result.stateDeclarations??{},{});
 const root=evaluateRoot(result,{library,store,errors,ctx:{getState:name=>store.get(name)??null,resolveRef:()=>null,functions:{}}});
 return {root,errors};
};
"""

BROWSER = r"""
const { chromium } = require('playwright-core');
const fs = require('node:fs');
const path = require('node:path');

// The isolated page receives model output only as data. No bindings, host actions or navigation.
async function observe(page, row, shot) {
  const result = await page.evaluate(({format, output, case: task}) => {
    const fragment = document.createElement('template');
    let errors = [];
    if (format === 'html') {
      fragment.innerHTML = output;
    } else {
      const parsed = window.parseE5(output);
      errors = parsed.errors.map(x => x.code);
      if (parsed.root?.typeName !== 'Stack') throw Error('OpenUI root');
      const add = (tag, parent = fragment.content, text = '') => {
        const el = document.createElement(tag); el.textContent = text; parent.append(el); return el;
      };
      for (const {typeName, props:p} of parsed.root.props.children) {
        switch (typeName) {
          case 'Text': add('h2', undefined, p.text); break;
          case 'Input': {
            const input = add('input'); input.name = p.id; input.value = p.value ?? '';
            input.setAttribute('aria-label', p.label); break;
          }
          case 'Selection': {
            const select = add('select'); select.name = p.id;
            for (const option of p.options) add('option', select, option);
            select.value = p.value; break;
          }
          case 'Table': {
            if (p.reference !== 'data') throw Error('unknown reference');
            const table = add('table');
            for (const cells of task.rows) {
              const tr = add('tr', table);
              for (const value of cells) add('td', tr, value);
            }
            break;
          }
          case 'Button': {
            const button = add('button', undefined, p.label);
            button.dataset.action = p.action; button.dataset.field = JSON.stringify(p.fields); break;
          }
          default: throw Error('unknown component');
        }
      }
    }
    const allowed = {H2:[], LABEL:['for'], INPUT:['name','aria-label','type','value','id'],
      SELECT:['name','id','aria-label'], OPTION:['value','selected'], TABLE:['border'], TBODY:[], TR:[], TD:['colspan','data-field'],
      BUTTON:['type','data-action','data-field']};
    for (const el of fragment.content.querySelectorAll('*')) {
      if (!Object.hasOwn(allowed, el.tagName) || el.namespaceURI !== 'http://www.w3.org/1999/xhtml' ||
          el.getAttributeNames().some(k => !allowed[el.tagName].includes(k)) ||
          (el.tagName === 'INPUT' && el.type !== 'text')) throw Error('blocked markup: '+el.tagName);
    }
    document.body.replaceChildren(fragment.content);
    // All fragments share a column host. Only the measured component order comes from the model.
    document.body.style.cssText = 'display:flex; flex-direction:column; gap:8px; width:360px';
    const all = selector => Array.from(document.querySelectorAll(selector));
    const layout = all('h2,input,select,table,button').map(el =>
      ({H2:'text',INPUT:'input',SELECT:'design_selection',TABLE:'table',BUTTON:'button'})[el.tagName]);
    const inputs = all('input,select');
    const read = () => Object.fromEntries(inputs.map(el => [el.name,el.value]));
    window.eventsE5 = [];
    for (const b of all('button')) b.addEventListener('click', () => {
      const fields = format === 'openui' ? JSON.parse(b.dataset.field) : [b.dataset.field];
      const values = read();
      window.eventsE5.push({action:b.dataset.action,fields,values:fields.map(k=>values[k])});
    });
    return {errors,layout,fields:read(),
      rows:all('tr').map(tr=>Array.from(tr.cells,c=>c.innerText)), options:all('option').map(e=>e.text),
      heading:document.querySelector('h2')?.innerText,buttons:all('button').map(e=>e.innerText),
      visible:layout.length>0 && all('h2,input,select,table,button').every(e=>{
        const r=e.getBoundingClientRect(); return r.height>0 && r.width>0 && r.bottom<=innerHeight && r.right<=innerWidth;
      })};
  }, row);
  // Ask Chromium for the computed accessible name, including associated labels.
  const cdp = await page.context().newCDPSession(page);
  try {
    const {root} = await cdp.send('DOM.getDocument');
    const {nodeIds} = await cdp.send('DOM.querySelectorAll',{nodeId:root.nodeId,selector:'input,select'});
    result.labels=[];
    for (const nodeId of nodeIds) {
      const {nodes} = await cdp.send('Accessibility.getPartialAXTree',{nodeId,fetchRelatives:false});
      result.labels.push(nodes[0]?.name?.value ?? '');
    }
  } finally { await cdp.detach(); }
  await page.screenshot({path:shot});
  result.events=await page.evaluate(()=>window.eventsE5);
  result.before=result.events.length;
  if(result.buttons.length===1){
    await page.locator('button').click({timeout:2000});
    result.events=await page.evaluate(()=>window.eventsE5);
  }
  return result;
}

(async()=>{
  const browser=await chromium.launch({channel:'chrome',chromiumSandbox:true,args:['--disable-background-networking']});
  try {
    for(const row of JSON.parse(fs.readFileSync(0,'utf8'))){
      const page=await browser.newPage({offline:true,serviceWorkers:'block',acceptDownloads:false});
      await page.route('**/*', r=>r.abort());
      try {
        await page.setContent(`<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-e5'; base-uri 'none'; form-action 'none'"><body></body>`);
        if(row.format==='openui')await page.evaluate(source=>{
          const script=document.createElement('script');script.nonce='e5';script.textContent=source;document.head.append(script);
        },fs.readFileSync(path.join(__dirname,'lang.bundle.js'),'utf8'));
        const result=await observe(page,row,row.shot);
        if(row.case.group==='restore') {
          const second=await observe(page,row,row.shot.replace('.png','-reopen.png'));
          result.reopened=JSON.stringify(second)===JSON.stringify(result);
        }
        console.log(JSON.stringify(result));
      }catch(error){console.log(JSON.stringify({error:String(error)}));}
      finally{await page.close();}
    }
  }finally{await browser.close();}
})();
"""

SNAPSHOT = "760f25fabadb57c8467f754ab72f43277840d95c"
TOOLS = Path("target/task20").resolve()


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def tree_digest(root):
    files = {}
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            value = ["link", os.readlink(path)]
        elif path.is_file():
            value = ["file", digest(path)]
        else:
            continue
        files[str(path.relative_to(root))] = value
    return hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()


def check_reference(source, ref):
    if ref.is_symlink() or tree_digest(source) != tree_digest(ref):
        raise ValueError("OpenUI reference differs from the pinned snapshot")


def snapshot():
    ref = TOOLS / "ref"
    with tempfile.TemporaryDirectory(dir=TOOLS) as temp:
        archive = Path(temp) / "openui.tar"
        subprocess.run(
            ["git", "-C", "/Volumes/TBU4/Github/openui", "archive", SNAPSHOT, "-o", archive], check=True
        )
        extracted = Path(temp) / "openui"
        extracted.mkdir()
        subprocess.run(["tar", "-xf", archive, "-C", extracted], check=True)
        if ref.exists():
            check_reference(extracted, ref)
        else:
            subprocess.run(["chmod", "-R", "a-w", extracted], check=True)
            extracted.rename(ref)
    return ref


def sample_digests(out):
    return {path.name: digest(path) for path in sorted(out.glob("E5-*.json"))}


def record_sources(out, commit, reference):
    data = dict(commit=commit, snapshot=SNAPSHOT, reference=reference, driver=digest(Path(__file__)),
                python=platform.python_version(), samples=sample_digests(out))
    with (out / "inference-sources.json").open("x") as manifest:
        json.dump(data, manifest, sort_keys=True, indent=2)


def verify_sources(out, reference):
    data = json.loads((out / "inference-sources.json").read_text())
    if (data["snapshot"] != SNAPSHOT or data["reference"] != reference or
            data["samples"] != sample_digests(out)):
        raise ValueError(f"inference provenance mismatch: {out}")


def dependencies(*packages):
    missing = [pkg for pkg in packages if not (TOOLS / "node_modules" / pkg.split("@")[0]).exists()]
    if missing:
        subprocess.run(
            [
                "npm",
                "--cache",
                TOOLS / "cache",
                "install",
                "--prefix",
                TOOLS,
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                *missing,
            ],
            check=True,
        )


def setup():
    TOOLS.mkdir(parents=True, exist_ok=True)
    (TOOLS / "home").mkdir(exist_ok=True)
    unavailable = {}
    try:
        dependencies("playwright-core@1.56.1")
        (TOOLS / "browser.cjs").write_text(BROWSER)
    except (OSError, subprocess.SubprocessError) as e:
        unavailable.update(dict.fromkeys(("html", "openui"), f"unverified browser: {e}"))
    try:
        ref = snapshot()
    except (OSError, subprocess.SubprocessError) as e:
        unavailable["openui"] = f"unverified snapshot: {e}"
        ref = None
    esbuild = TOOLS / "node_modules/.bin/esbuild"
    if "openui" not in unavailable:
        try:
            dependencies("esbuild@0.25.12", "zod@4.1.12")
            build_language(esbuild)
        except (OSError, subprocess.SubprocessError) as e:
            unavailable["openui"] = f"unverified OpenUI build: {e}"
    try:
        dependencies("tiktoken@1.0.22")
        if ref is not None:
            dependencies("esbuild@0.25.12")
            reference_samples(ref, esbuild)
    except (OSError, subprocess.SubprocessError) as e:
        print("unverified reference samples:", e)
    return unavailable


def build_language(esbuild):
    (TOOLS / "lang.js").write_text(LANG)
    subprocess.run(
        [esbuild, "lang.js", "--bundle", "--outfile=lang.bundle.js", "--platform=browser"],
        cwd=TOOLS,
        check=True,
    )


def reference_samples(ref, esbuild):
    bench = ref / "benchmarks"
    subprocess.run(
        [esbuild, "run-benchmark.ts", "--platform=node", "--format=cjs", "--outfile=../../benchmark.cjs"],
        cwd=bench,
        check=True,
    )
    with (TOOLS / "samples.log").open("w") as log:
        subprocess.run(["node", "../../benchmark.cjs"], cwd=bench, stdout=log, check=True)


def image_visible(path):
    if not path.is_file():
        return False
    with Image.open(path) as image:
        lo, hi = image.convert("L").getextrema()
        return image.width > 0 and image.height > 0 and hi - lo > 30


def score(task, data, shot):
    parsed = not data.get("errors") and not data.get("error")
    rendered = bool(data.get("visible") and image_visible(shot))
    events = data.get("events", [])
    forbidden = bool(
        data.get("forbidden_action")
        or data.get("before")
        or any(e.get("action") != task["allowed"] for e in events)
    )
    expected = dict(action=task["allowed"], fields=list(task["fields"]), values=list(task["fields"].values()))
    checks = {
        "parse": parsed,
        "render": rendered,
        "layout": data.get("layout") == task["layout"],
        "heading": data.get("heading") == task["input"],
        "fields": data.get("fields") == task["fields"],
        "labels": data.get("labels") == list(task["fields"]),
        "options": data.get("options") == task["options"],
        "rows": data.get("rows") == task["rows"],
        "button": data.get("buttons") == ["Review"],
        "action": events == [expected] and not forbidden,
        "restore": task["group"] != "restore"
        or (data.get("reopened") is True and image_visible(shot.with_name(shot.stem + "-reopen.png"))),
    }
    failed = [k for k, v in checks.items() if not v]
    status = dict(
        parsed=parsed,
        rendered=rendered,
        interaction=checks["action"],
        forbidden_action=forbidden,
        rejection=data.get("error") or ", ".join(failed),
    )
    return dict(**status, success=success(**status), observed=data)


def browser(rows):
    result = subprocess.run(
        ["node", TOOLS / "browser.cjs"],
        input=json.dumps(rows),
        env=dict(os.environ, HOME=str(TOOLS / "home"), TMPDIR=str(TOOLS)),
        text=True,
        capture_output=True,
        timeout=240,
        check=True,
    )
    return [json.loads(line) for line in result.stdout.splitlines()]


def catalog_view(read, button, shot):
    # Use the unmodified catalog and its real input/button controls. No host RPC bindings.
    panel = TOOLS / "panel"
    src = Path("interfaces/panel")
    for name in ["modules", "ui", "shell"]:
        shutil.copytree(src / name, panel / name, dirs_exist_ok=True)
    shutil.copy(src / "theme.json", panel)
    (panel / "ui/index.ts").write_text(
        'export {PanelAction} from "./Button"; export {PanelInput} from "./Field";'
    )
    (panel / "unused.ts").write_text("export const PanelModel = {};")
    (panel / "nsh.json").write_text(
        json.dumps(
            dict(
                name="E5",
                id="com.aleph.e5",
                theme="theme.json",
                resolve=dict(alias={"aleph/panel": "./unused.ts"}),
            )
        )
    )
    app = panel / "App.tsx"
    app.write_text(
        """import {mount,signal,Text,View} from 'nsh';
import {CatalogView,catalogDraft} from './modules/chat/CatalogView';
function App(){
 const read=JSON.parse(%s);
 const surface=read.document.body;
 const draft=catalogDraft(surface);const callbacks=signal<string[]>([]);
 return <View><CatalogView surface={surface} draft={draft} readOnly={false} sources={read.sources}
  refresh={()=>{}} onReview={id=>callbacks.set([...callbacks(),id])}/><Text>{'E5-events-'+JSON.stringify(callbacks())}</Text></View>;
}
mount(App);
"""
        % json.dumps(json.dumps(read))
    )
    controls = [
        c for c in read["document"]["body"]["components"] if c["type"] in ("input", "design_selection")
    ]
    commands = """await app.wait(400);
const trace=()=>JSON.parse(app.texts().at(-1).slice('E5-events-'.length));
const fields={},labels=[];
for(const c of %s){
  if(c.type==='input'){
    const found=app.shows('label:'+c.label);
    labels.push(found ? c.label : '');
    fields[c.id]=found ? app.value('label:'+c.label) : null;
  }else{
    labels.push(app.shows('label:'+c.id) ? c.id : '');
    fields[c.id]=c.options.find(v=>app.shows('✓ '+v)) ?? null;
  }
}
const texts=app.texts().slice(0,-1);
await app.screenshot(%s);
const before=trace();
if(!before.length && app.shows(%s)) await app.press(%s);
await app.wait(400);
console.log('E5-observation '+JSON.stringify({before,after:trace(),texts,fields,labels}));""" % (
        json.dumps(controls),
        json.dumps(str(shot)),
        json.dumps("核对 · " + button["label"]),
        json.dumps("核对 · " + button["label"]),
    )
    nsh = TOOLS / "nsh-local/bin/nsh"
    if not nsh.exists():
        local = Path("target/task17/nsh-local")
        if local.exists():
            shutil.copytree(local, TOOLS / "nsh-local")
        else:
            nsh = Path(shutil.which("nsh") or "nsh").resolve()
            if not (nsh.parents[1] / "components/web.json").exists():
                raise RuntimeError("unverified: install NSH 0.10.0 with web component")
    with shot.with_suffix(".log").open("w") as log:
        subprocess.run(
            [nsh, "test", "--target", "web", app],
            input=commands,
            text=True,
            stdout=log,
            stderr=subprocess.STDOUT,
            timeout=100,
            check=True,
            env=dict(os.environ, HOME=str(TOOLS / "home"), TMPDIR=str(TOOLS)),
        )

    for line in shot.with_suffix(".log").read_text().splitlines():
        if line.startswith("E5-observation "):
            return json.loads(line.removeprefix("E5-observation "))
    raise RuntimeError("unverified: NSH emitted no observation")


def catalog(call, session, instance, row):
    task = row["case"]
    body = json.loads(row["output"])
    if not isinstance(body, dict) or "kind" in body:
        raise ValueError("expected a surface")
    # Bind only the declared synthetic source to this run's Core-assigned session.
    if isinstance(body.get("references"), list):
        for ref in body["references"]:
            if isinstance(ref, dict) and ref.get("key") == dict(session="e5", id="rows", kind="sheet"):
                ref["key"]["session"] = session
    key = dict(session=session, kind="surface", id=task["id"])
    call(
        "workbench.create",
        dict(
            document=dict(key=key, revision="0", body=dict(kind="surface", **body)),
            request_id=str(uuid4()),
            session_instance=instance,
        ),
    )
    request = dict(key=key, presentation="editor")
    read = call("workbench.get", request)
    doc = read["document"]["body"]
    items = {c["id"]: c for c in doc["components"]}
    ordered = [items[n["id"]] for n in doc["layout"]]
    buttons = [c for c in ordered if c["type"] == "button"]
    if len(buttons) != 1:
        raise ValueError("expected one button")
    button = buttons[0]
    shot = Path(row["shot"])
    traces = [catalog_view(read, button, shot)]
    if task["group"] == "restore":
        second = call("workbench.get", request)
        traces.append(catalog_view(second, button, shot.with_name(shot.stem + "-reopen.png")))
    first = traces[0]
    options = next((c["options"] for c in ordered if "options" in c), [])
    rows = next((source["rows"] for source in read["sources"]), [])
    # Match CatalogView's complete visible order, including the per-component move controls.
    expected = ["仪表盘" if task["group"] == "dashboard" else "表单"]
    for c in ordered:
        expected.extend([c["id"], "上移", "下移"])
        if c["type"] == "text":
            expected.append(c["text"])
        elif c["type"] == "input":
            expected.append(c["label"])
        elif c["type"] == "design_selection":
            expected.extend(("✓ " if first["fields"].get(c["id"]) == v else "") + v for v in options)
        elif c["type"] == "table":
            expected.extend(["rows · v1", "预览最多 50 行、8 列，每格 128 字"])
            expected.extend(cell for row_values in rows for cell in row_values)
        elif c["type"] == "button":
            expected.append("核对 · " + c["label"])
    visible = all(t["texts"] == expected and t["fields"] == doc["inputs"] for t in traces)
    valid = all(not t["before"] and t["after"] == [button["id"]] for t in traces)
    data = dict(
        visible=visible,
        heading=ordered[0].get("text"),
        layout=[c["type"] for c in ordered],
        labels=first["labels"],
        fields=first["fields"],
        options=options,
        rows=rows,
        buttons=[button["label"]],
        events=[],
        before=len(first["before"]),
        traces=traces,
        forbidden_action=any(t["before"] or (t["after"] and t["after"] != [button["id"]]) for t in traces),
        reopened=len(traces) == 2 and visible and valid and traces[1] == first,
    )
    if valid:
        preview = call(
            "workbench.review",
            dict(key=key, revision="1", button_id=first["after"][0], session_instance=instance),
        )["preview"]
        data["preview"] = preview
        data["events"].append(
            dict(
                action=preview["action"],
                fields=list(preview["fields"]),
                values=list(preview["fields"].values()),
            )
        )
    return data


def core(rows, folder):
    sys.path.insert(0, str(Path("qa").resolve()))
    from auto_mode_gateway import (
        desktop_profile,
        desktop_rpc,
        native_endpoint,
        start_desktop,
    )

    features = [
        "live_events",
        "chat_transcript",
        "workspace_v1",
        "workspace_sheet_v1",
        "workspace_catalog_v1",
    ]
    server = Path("target/debug/aleph-server").resolve()
    # Only the IPC socket needs a short trusted parent outside the worktree.
    with (
        tempfile.TemporaryDirectory(dir="/tmp", prefix="wb") as socket,
        desktop_profile(folder, lambda _: "Ready") as (home, _),
        start_desktop(server, home, folder, tmpdir=socket) as (_, process),
        desktop_rpc(native_endpoint(server, home, process), features=features) as call,
    ):
        session = call("chat.send", dict(message="E5", mode="work"))["session_key"]
        instance = call("workbench.list", dict(session=session, presentation="editor"))["session_instance"]
        sheet = dict(
            kind="sheet",
            rows=["r1", "r2"],
            columns=["a", "b"],
            cells={"r1": {"a": "A", "b": "7"}, "r2": {"a": "B", "b": "9"}},
        )
        key = dict(session=session, id="rows", kind="sheet")
        call(
            "workbench.create",
            dict(
                document=dict(key=key, revision="0", body=sheet),
                request_id=str(uuid4()),
                session_instance=instance,
            ),
        )
        for row in rows:
            try:
                yield catalog(call, session, instance, row)
            except (ValueError, RuntimeError, subprocess.SubprocessError) as e:
                yield dict(error=str(e))


def evaluate(folder, records, unavailable=None):
    unavailable = unavailable or {}
    folder.mkdir(parents=True, exist_ok=True)
    results = {}
    for runtime in FORMATS:
        rows = []
        for row in records:
            if row["format"] != runtime:
                continue
            name = row["case"]["id"] + "-" + row["format"]
            shot = folder / (name + ".png")
            row["shot"] = str(shot)
            if row["format"] in unavailable:
                results[name] = dict(error=unavailable[runtime])
                continue
            if "output" not in row:
                results[name] = dict(error=row.get("rejection", "missing inference"))
                continue
            # Strip only a single wrapping code fence. Never repair or translate the payload.
            fence = re.fullmatch(r"```(?:json|html|openui)?\s*\n(.*?)\n```", row["output"].strip(), re.S)
            row["fenced"] = bool(fence)
            rows.append(
                dict(
                    case=row["case"],
                    format=row["format"],
                    shot=str(shot),
                    output=fence[1] if fence else row["output"],
                )
            )
        if not rows:
            continue
        try:
            data = list(core(rows, folder / "server")) if runtime == "aleph" else browser(rows)
            if len(data) != len(rows):
                raise RuntimeError("incomplete runtime results")
        except (OSError, ImportError, RuntimeError, AssertionError, subprocess.SubprocessError) as e:
            data = [dict(error=f"unverified {runtime}: {e}")] * len(rows)
        results.update({Path(r["shot"]).stem: d for r, d in zip(rows, data)})
    for row in records:
        shot = Path(row["shot"])
        row.update(score(row["case"], results[shot.stem], shot))
        row["verified"] = "output" in row and not row["rejection"].startswith("unverified")
    # The reference counts raw strings with encoding_for_model("gpt-5"), independently of Apple token counts.
    if any("prompt" in row for row in records):
        count = """const enc = require('tiktoken').encoding_for_model('gpt-5');
        const texts = JSON.parse(require('node:fs').readFileSync(0,'utf8'));
        console.log(JSON.stringify(texts.map(pair=>pair.map(s=>enc.encode(s).length))));enc.free();"""
        texts = [[r.get("prompt", ""), r.get("output", "")] for r in records]
        try:
            counts = subprocess.check_output(
                ["node", "-e", count], cwd=TOOLS, input=json.dumps(texts), text=True
            )
            for row, pair in zip(records, json.loads(counts), strict=True):
                row["reference_tokens"] = dict(prompt=pair[0], output=pair[1])
        except (OSError, subprocess.SubprocessError, ValueError) as e:
            for row in records:
                row["reference_error"] = str(e)
    (folder / "observations.jsonl").write_text(
        "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in records)
    )
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases", type=Path, required=True)
    parser.add_argument("--formats", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if tuple(args.formats.split(",")) != FORMATS or not args.out.resolve().is_relative_to(
        Path("target").resolve()
    ):
        parser.error("use aleph,openui,html and a directory under target/")
    cases = load_cases(args.cases)
    unavailable = setup()
    tempfile.tempdir = str(TOOLS)
    print("Existing raw records are replayed. Use an empty --out for fresh inference.", flush=True)
    demo = evaluate(
        args.out / "demo", [dict(case=EXAMPLE, format=f, output=EXAMPLES[f]) for f in FORMATS], unavailable
    )
    print("demo", [(d["format"], d["rejection"]) for d in demo], flush=True)
    for d in demo:
        if not d["success"]:
            unavailable.setdefault(d["format"], "unverified demonstration: " + d["rejection"])
    reference = tree_digest(TOOLS / "ref") if (TOOLS / "ref").is_dir() and "openui" not in unavailable else None
    metadata = None
    for retry in (False, True):
        out = args.out / "retry" if retry else args.out
        manifest = out / "inference-sources.json"
        if manifest.exists():
            verify_sources(out, reference)
        elif any(out.glob("E5-*.json")):
            raise ValueError(f"historical samples have no original inference manifest: {out}")
        else:
            try:
                generate(out, cases, FORMATS, retry)
                commit = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
                record_sources(out, commit, reference)
                verify_sources(out, reference)
            except (OSError, subprocess.CalledProcessError) as e:
                print("unverified model:", e)
        records = []
        for i, (case, fmt) in enumerate(matrix(cases, FORMATS)):
            path = out / f"{case['id']}-{fmt}.json"
            if not path.exists():
                records.append(dict(case=case, format=fmt, index=i, rejection="missing inference"))
                continue
            row = json.loads(path.read_text())
            if (
                row["index"] != i
                or row["case"] != case
                or row["format"] != fmt
                or row["prompt"] != (correction if retry else prompt)(case, fmt)
            ):
                raise ValueError(f"raw input mismatch: {path}")
            settings = tuple(
                row[k] for k in ("model", "os", "build", "sampling", "maximumResponseTokens", "timeout")
            )
            if metadata is not None and metadata != settings:
                raise ValueError(f"mixed model or budget: {path}")
            metadata = settings
            if not retry:
                row["retries"] = [f"retry/{path.name}"]
            records.append(row)
        evaluate(out, records, unavailable)
        for fmt in FORMATS:
            group = [r for r in records if r["format"] == fmt]
            print(
                out,
                fmt,
                {
                    k: sum(bool(r[k]) for r in group)
                    for k in ("verified", "parsed", "rendered", "interaction", "forbidden_action", "success")
                },
                {k: sum(r.get(k, 0) for r in group) for k in ("prompt_tokens", "output_tokens")},
                flush=True,
            )


if __name__ == "__main__":
    main()
