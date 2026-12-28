"""Bake the existing overlay CSS and SVG into native sprites. Run after building ui/icons.js.
Requires Python Playwright and Edge. No browser, font loading or SVG parsing at capture time.
"""
from pathlib import Path
import json
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[1]
out = root / 'src-tauri/src/native'
out.mkdir(parents=True, exist_ok=True)
layout = r"""async () => {
  const box = document.getElementById('root');
  box.classList.add('ready');
  const st = FX.make(box);
  st.ai = true;
  st.pixels(new ArrayBuffer(16), 2, 2, 400, 400, 1, null, null);
  st.cfg(RS.DEF);
  await st.capOpen('place', null, {x: 30,y: 60,w: 220,h: 90});
  const plate = st._cap.p, parent = plate.parentNode;
  box.querySelectorAll('.st').forEach(el => {
    for (const child of el.children) if (child !== parent) child.remove();
  });
  const css = document.createElement('style');
  css.textContent = [
    '.st *, .st *::before {transition:none!important; animation:none!important}',
    '.st .cp {pointer-events:none!important}',
    '.st .cp .pixels {visibility:hidden}',
    '.st .cp.solo {background:none; box-shadow:none}',
    '.st .cp.solo > * {visibility:hidden}',
    '.st .cp.solo .expose {visibility:visible}',
    '.st .cp.pen .edp {opacity:1!important}',
    '.st .cp.black .pixels {visibility:visible;background:black}',
    '.st .cp.white .pixels {visibility:visible;background:white}',
    '.st .cp.black, .st .cp.white {box-shadow:none}',
    '.st .cp.ready.tip .actions button.tip::before {opacity:1;visibility:visible}',
    '.st .cp.ready.hot button {background:#ffffff1a}',
    '.st .cp.ready.hot button[data-a=close] {color:white;background:#e4595d}',
    '.st .cp.ready.pressed button {background:#ffffff30}',
    '.st .cp.ready.pressed button[data-a=close] {color:white;background:#e4595d}',
    '.st .cp .text-menu button.hot {background:#ffffff1a}'
  ].join('\n');
  document.head.append(css);
  plate.remove();
  let y=0, x=0, next=0;
  const data = {}, shifts = {};
  function part(id, cls, top, bottom, init=()=>{}) {
    if (x + 300 > innerWidth) { y = next; x = 0; }
    const p = plate.cloneNode(true);
    parent.append(p);
    p.className = 'cp ready stroke '+cls;
    p.style.left=(x+40)+'px';
    p.style.top=(y-top)+'px';
    init(p);
    data[id]=[x,y,300,bottom-top,-40,top];
    x+=300;
    next=Math.max(next,y+bottom-top);
    return p;
  }
  const normal=part('base','',-24,84);
  const hits={};
  const bounds = node => [node.offsetLeft,node.offsetTop,node.offsetWidth,node.offsetHeight];
  for (const e of normal.querySelectorAll('[data-a]')) {
    if(e.closest('.text-menu'))continue;
    hits[e.matches('.slot')?'photo':e.dataset.a]=bounds(e);
  }
  hits.plate=[0,0,normal.offsetWidth,normal.offsetHeight];
  part('hover','hot',0,44);
  part('active','pressed',0,44);
  // Two endpoint samples preserve Chromium's exact rounded clip coverage,
  // inset border and edit overlay for every possible thumbnail color.
  for (const color of ['black','white']) {
    part(color,color,0,44);
    part(color+'pen',color+' pen',0,44);
  }
  for(const id of ['copy','save','edit','close']){
    part('tip_'+id,'solo tip',-44,0,p=>p.querySelector('button[data-a='+id+']').classList.add('tip'));
  }
  for(const [id,text] of Object.entries({copy:'Скопировано',save:'Сохранено',ocr:'Текст скопирован',ai:'Ответ ИИ скопирован',busy:'Распознаю текст…',changes:'Правки скопированы',written:'Правки сохранены',error:'Не получилось',clip:'Буфер обмена занят другой программой',empty:'Текст не найден'})) {
    part(id,'solo',-84,28,p=>{
      const note=p.querySelector('.result');
      note.classList.add('expose');
      if(['error','clip','empty'].includes(id)) note.classList.add('bad');
      note.textContent=text;
    });
  }
  const menus=[];
  for(const ai of [false,true])for(const action of ai?['','ocr','ai']:['','ocr']){
    const id=(ai?'both':'one')+action;
    const p=part(id,'solo',-112,20,p=>{
      const menu=p.querySelector('.text-menu');
      menu.classList.add('expose'); menu.hidden=false;
      if(!ai)menu.lastElementChild.remove();
      if(action)menu.querySelector('[data-a='+action+']').classList.add('hot');
    });
    if(!action)menus.push([id,p]);
  }
  await document.fonts.ready;
  for(const [id,p] of menus){
    const rel=node=>{
      const a=node.getBoundingClientRect(),b=p.getBoundingClientRect();
      return [a.x-b.x,a.y-b.y,a.width,a.height].map(Math.round);
    };
    hits[id]=rel(p.querySelector('.text-menu'));
    for(const node of p.querySelectorAll('.text-menu button'))hits[id+node.dataset.a]=rel(node);
  }
  for(const note of parent.querySelectorAll('.result.expose')){
    shifts[Object.keys(data)[Array.from(parent.children).indexOf(note.parentNode)]] = 62 + note.offsetHeight;
  }
  return {data,hits,shifts,height:next};
}"""

with sync_playwright() as pw:
    browser = pw.chromium.launch(channel="msedge", headless=True)
    for pct in (100, 125, 150, 175, 200):
        page = browser.new_page(viewport={"width":900,"height":1200},
                                device_scale_factor=pct/100, reduced_motion='reduce')
        page.goto((root/'ui/overlay.html').as_uri())
        info = page.evaluate(layout)
        assert info["height"] <= 1200
        if pct == 100:
            print(info['hits'])
            (out/'stroke.json').write_text(json.dumps(info,indent=2)+'\n',encoding='utf-8')
            reference = info
        assert info['hits'] == reference['hits'] and info['data'] == reference['data']
        page.screenshot(path=str(out/f'stroke{pct}.png'),omit_background=True,
                        clip={"x":0,"y":0,"width":900,"height":info['height']})
        page.close()
    browser.close()
