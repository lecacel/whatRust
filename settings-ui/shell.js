"use strict";
const invoke=window.__TAURI__.core.invoke;
const select=document.getElementById("accounts"),measure=document.getElementById("account-size"),cards=document.getElementById("cards"),tabs=document.getElementById("tabs"),picker=document.querySelector(".account-picker");
let busy=false,activeId=null,tabsOn=true,lastList=[];
function fitSelectedName(){const text=select.selectedOptions[0]?.textContent||"Contas";measure.textContent=text;select.title=text;}
function el(tag,cls,text){const e=document.createElement(tag);if(cls)e.className=cls;if(text!==undefined)e.textContent=text;return e;}
function plusIcon(){const svg=document.createElementNS("http://www.w3.org/2000/svg","svg"),path=document.createElementNS("http://www.w3.org/2000/svg","path");svg.setAttribute("viewBox","0 0 24 24");svg.setAttribute("aria-hidden","true");path.setAttribute("d","M12 5v14 M5 12h14");svg.appendChild(path);return svg;}
// One card per account (photo or initial, name, unread badge) plus an "add" card
// that opens Settings, where accounts are created. The grid wraps.
function drawCards(list,current){
  cards.replaceChildren();
  for(const a of Profiles.sorted(list)){
    const li=el("li"),b=el("button","card");b.type="button";b.dataset.id=a.id;
    if(a.id===current)b.setAttribute("aria-current","true");
    const avatar=el("span","avatar");
    if(a.photo){const img=el("img");img.src=a.photo;img.alt="";avatar.appendChild(img);}else avatar.textContent=Profiles.initial(a.name);
    b.append(avatar,el("span","card-name",a.name));
    if(a.is_default)b.appendChild(el("span","card-sub","Conta inicial"));
    const count=Profiles.badgeText(a.unread);
    if(count){const badge=el("span","count",count);badge.setAttribute("aria-hidden","true");b.appendChild(badge);}
    b.setAttribute("aria-label",a.name+(count?" · "+a.unread+" "+t("conversas não lidas"):""));
    b.onclick=()=>invoke("open_account",{id:a.id}).catch(()=>refresh());
    li.appendChild(b);cards.appendChild(li);
  }
  const li=el("li"),add=el("button","card add");add.type="button";
  const avatar=el("span","avatar");avatar.appendChild(plusIcon());
  add.append(avatar,el("span","card-name","Adicionar conta"));
  add.onclick=()=>invoke("open_app_panel");
  li.appendChild(add);cards.appendChild(li);
}
// Account tabs (Marcel fork): one tab per account with its unread badge and
// a WORK marker, plus a "+" tab that opens Settings to add an account.
function drawTabs(list,current){
  tabs.replaceChildren();
  for(const a of Profiles.sorted(list)){
    const b=el("button","tab");b.type="button";b.dataset.id=a.id;
    if(a.id===current)b.setAttribute("aria-current","true");
    b.appendChild(el("span","tab-name",a.name));
    if(a.work)b.appendChild(el("span","work","WORK"));
    const count=Profiles.badgeText(a.unread);
    if(count){const badge=el("span","count",count);badge.setAttribute("aria-hidden","true");b.appendChild(badge);}
    b.title=a.name+(count?" · "+a.unread+" "+t("conversas não lidas"):"");
    b.setAttribute("aria-label",b.title);
    b.onclick=()=>invoke("open_account",{id:a.id}).catch(()=>refresh());
    tabs.appendChild(b);
  }
  const add=el("button","tab add","+");add.type="button";
  add.title=t("Adicionar conta");add.setAttribute("aria-label",t("Adicionar conta"));
  add.onclick=()=>invoke("open_app_panel");
  tabs.appendChild(add);
  tabs.hidden=!tabsOn;
  picker.hidden=tabsOn;
  document.getElementById("logo").hidden=tabsOn;
  document.getElementById("remind").hidden=!tabsOn;
}
window.refresh=async(currentId,tabsFlag)=>{
  if(currentId!==undefined)activeId=currentId;
  if(tabsFlag!==undefined)tabsOn=!!tabsFlag;
  if(busy)return;busy=true;
  try{
    const list=await invoke("list_accounts"),previous=select.value;
    select.replaceChildren();
    for(const a of list){const option=document.createElement("option");option.value=a.id;option.textContent=a.name+(a.unread?" · "+a.unread:"");select.appendChild(option);}
    const chosen=activeId||previous||list.find(a=>a.is_default)?.id;
    if(list.some(a=>a.id===chosen))select.value=chosen;
    fitSelectedName();
    lastList=list;
    drawTabs(list,activeId);
    drawCards(list,activeId);
  }catch{}finally{busy=false;}
};
document.getElementById("settings").onclick=()=>invoke("open_app_panel");
document.getElementById("remind").onclick=()=>invoke("remind_current_chat").catch(()=>{});
// The logo opens the same account menu as the switcher next to it (issue #128).
document.getElementById("logo").onclick=()=>{select.focus();try{select.showPicker();}catch{}};
select.onchange=()=>{fitSelectedName();invoke("open_account",{id:select.value}).catch(()=>refresh());};
document.addEventListener("keydown",e=>{
  if(!(e.ctrlKey||e.metaKey)||e.altKey)return;
  const list=Profiles.sorted(lastList);
  if(list.length<2)return;
  let target=null;
  if(e.key==="Tab"){
    const i=list.findIndex(a=>a.id===activeId);
    target=list[(i+(e.shiftKey?-1:1)+list.length)%list.length];
  }else if(/^[1-9]$/.test(e.key)&&!e.shiftKey){
    target=list[Number(e.key)-1];
  }
  if(target){e.preventDefault();invoke("open_account",{id:target.id}).catch(()=>refresh());}
});
invoke("get_settings").then(v=>{if(v&&v.settings)tabsOn=v.settings.account_tabs!==false;}).catch(()=>{}).finally(()=>refresh());
