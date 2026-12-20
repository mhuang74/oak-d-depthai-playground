#include "http_status.h"

#include <cmath>
#include <cstdio>
#include <cstring>

#include "cJSON.h"
#include "esp_http_server.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_timer.h"
#include "esp_wifi.h"

#include "squat_state.h"

static const char* TAG = "http_status";

static const char kIndexHtml[] =
    "<!doctype html>\n"
    "<html lang=\"en\">\n"
    "<head>\n"
    "<meta charset=\"utf-8\">\n"
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n"
    "<title>OAK posture coach</title>\n"
    "<style>\n"
    "body{font-family:system-ui,sans-serif;margin:1.5rem;background:#111;color:#eee}\n"
    "h1{font-size:1.25rem;margin:0 0 1rem}\n"
    ".wrap{display:flex;gap:1.5rem;flex-wrap:wrap;align-items:flex-start}\n"
    "canvas{background:#181818;border:1px solid #555;border-radius:6px}\n"
    "table{border-collapse:collapse;font-variant-numeric:tabular-nums}\n"
    "td{padding:.1rem .9rem .1rem 0}\n"
    "td:first-child{color:#999}\n"
"input,select,button{background:#181818;color:#eee;border:1px solid #555;border-radius:4px;padding:.2rem .5rem;font:inherit}\n"
"button{cursor:pointer}\n"
    "#state{font-size:1.5rem;font-weight:600;letter-spacing:.05em;margin:0 0 .5rem}\n"
    "#faults.bad{color:#f88}\n"
    "ul{list-style:none;padding:0;margin:.3rem 0}\n"
    "li{padding:.15rem 0;border-bottom:1px solid #222;font-variant-numeric:tabular-nums}\n"
    "</style>\n"
    "</head>\n"
    "<body>\n"
    "<h1>OAK-D-IoT-40 posture coach</h1>\n"
    "<div class=\"wrap\">\n"
    "<div><canvas id=\"skel\" width=\"360\" height=\"360\"></canvas></div>\n"
    "<div>\n"
    "<p id=\"state\">connecting</p>\n"
    "<table>\n"
    "<tr><td>reps</td><td id=\"reps\">-</td></tr>\n"
    "<tr><td>knee</td><td id=\"knee\">-</td></tr>\n"
    "<tr><td>hip</td><td id=\"hip\">-</td></tr>\n"
    "<tr><td>torso</td><td id=\"torso\">-</td></tr>\n"
    "<tr><td>asymmetry</td><td id=\"asym\">-</td></tr>\n"
    "<tr><td>confidence</td><td id=\"conf\">-</td></tr>\n"
    "<tr><td>last rep faults</td><td id=\"faults\">-</td></tr>\n"
    "<tr><td>last rep min knee</td><td id=\"minknee\">-</td></tr>\n"
    "<tr><td>messages</td><td id=\"msgs\">-</td></tr>\n"
    "<tr><td>errors</td><td id=\"errors\">-</td></tr>\n"
    "<tr><td>last message age</td><td id=\"age\">-</td></tr>\n"
    "<tr><td>IP</td><td id=\"ip\">-</td></tr>\n"
    "<tr><td>RSSI</td><td id=\"rssi\">-</td></tr>\n"
    "<tr><td>uptime</td><td id=\"uptime\">-</td></tr>\n"
    "</table>\n"
    "<p><button id=\"cal\">Record Gold Standard</button></p>\n"
    "<p id=\"cal-status\">No gold standard yet</p>\n"
    "<p>last rep vs gold: <span id=\"verdict\">-</span></p>\n"
    "<div>\n"
    "<input id=\"gold-name\" maxlength=\"23\" placeholder=\"name\">\n"
    "<button id=\"gold-save\">Save</button>\n"
    "</div>\n"
    "<div>\n"
    "<select id=\"gold-list\"></select>\n"
    "<button id=\"gold-load\">Load</button>\n"
    "</div>\n"
    "<p id=\"gold-msg\"></p>\n"
    "<p>completed reps</p>\n"
    "<ul id=\"events\"></ul>\n"
    "</div>\n"
    "</div>\n"
    "<script>\n"
    "const CONN=[[11,12],[11,13],[13,15],[12,14],[14,16],[11,23],[12,24],[23,24],\n"
    "[23,25],[25,27],[24,26],[26,28],[27,31],[28,32],[0,11],[0,12],[0,1],[1,2],[2,3],\n"
    "[3,7],[0,4],[4,5],[5,6],[6,8],[9,10]];\n"
    "const canvas=document.getElementById('skel');\n"
    "const ctx=canvas.getContext('2d');\n"
    "function $(id){return document.getElementById(id);}\n"
    "function txt(id,v){$(id).textContent=v;}\n"
    "function num(v){return (v===undefined||v===null)?'-':v.toFixed(1);}\n"
    "function draw(lms){\n"
    "  ctx.clearRect(0,0,360,360);\n"
    "  ctx.strokeStyle='#333';ctx.lineWidth=1;ctx.strokeRect(0.5,0.5,359,359);\n"
    "  if(!lms||lms.length<33)return;\n"
    "  ctx.lineWidth=3;ctx.strokeStyle='#4fd1c5';\n"
    "  for(let k=0;k<CONN.length;k++){\n"
    "    const a=CONN[k][0],b=CONN[k][1];\n"
    "    if(lms[a][2]<0.3||lms[b][2]<0.3)continue;\n"
    "    ctx.beginPath();\n"
    "    ctx.moveTo(lms[a][0]*360,lms[a][1]*360);\n"
    "    ctx.lineTo(lms[b][0]*360,lms[b][1]*360);\n"
    "    ctx.stroke();\n"
    "  }\n"
    "  ctx.fillStyle='#eee';\n"
    "  for(let i=0;i<33;i++){\n"
    "    if(lms[i][2]<0.3)continue;\n"
    "    ctx.beginPath();\n"
    "    ctx.arc(lms[i][0]*360,lms[i][1]*360,3,0,6.2832);\n"
    "    ctx.fill();\n"
    "  }\n"
    "}\n"
    "function render(s){\n"
    "  const stale=(s.last_age_ms>1000)||s.msgs===0;\n"
    "  txt('state',stale?'NO POSE DATA':s.state);\n"
    "  txt('reps',s.reps);\n"
    "  txt('knee',num(s.knee)+' deg');\n"
    "  txt('hip',num(s.hip)+' deg');\n"
    "  txt('torso',num(s.torso)+' deg');\n"
    "  txt('asym',num(s.asym)+' deg');\n"
    "  txt('conf',num(s.conf));\n"
    "  const f=$('faults');\n"
    "  f.textContent=s.faults.length?s.faults.join(', '):'none';\n"
    "  f.className=s.faults.length?'bad':'';\n"
    "  txt('minknee',s.reps?num(s.min_knee_rep)+' deg':'-');\n"
    "  txt('msgs',s.msgs);\n"
    "  txt('errors',s.errors);\n"
    "  txt('age',stale?'no pose data':s.last_age_ms+' ms');\n"
    "  txt('ip',s.ip);\n"
    "  txt('rssi',s.rssi?s.rssi+' dBm':'-');\n"
    "  txt('uptime',Math.floor(s.uptime_ms/1000)+' s');\n"
    "  const ul=$('events');\n"
    "  ul.textContent='';\n"
    "  for(let i=s.events.length-1;i>=0;i--){\n"
    "    const e=s.events[i];\n"
    "    const li=document.createElement('li');\n"
    "    const faults=e.faults.length?e.faults.join(', '):'clean';\n"
    "    li.textContent=(e.t/1000).toFixed(1)+' s  knee '+num(e.knee)+'  torso '+num(e.torso)+'  asym '+num(e.asym)+'  '+faults;\n"
    "    ul.appendChild(li);\n"
    "  }\n"
    "  const c=s.cal||{},g=s.gold||{},v=s.verdict||{};\n"
    "  lastCalState=c.state;\n"
    "  let cs;\n"
    "  if(c.state==='COUNTDOWN'){\n"
    "    cs='Get ready: '+Math.ceil((c.remaining_ms||0)/1000)+' s. Click Record Gold Standard again to cancel.';\n"
    "  }else if(c.state==='RECORDING'){\n"
    "    cs='Recording gold standard: '+c.reps+'/5 squats. Click Record Gold Standard again to stop; stopping discards this run.';\n"
    "  }else if(c.state==='READY'&&g.valid){\n"
    "    const m='5 reps, knee '+num(g.min_knee)+' deg, torso '+num(g.torso)+' deg, asym '+num(g.asym)+' deg.';\n"
    "    cs=g.name?'Gold standard \"'+g.name+'\": '+m:'Unsaved gold standard: '+m+' Save it to reuse after reboot.';\n"
    "  }else{\n"
    "    cs='No gold standard yet.';\n"
    "  }\n"
    "  txt('cal-status',cs);\n"
    "  txt('verdict',!v.valid?'-':(v.good?'GOOD':'OFF GOLD: '+v.faults.join(', ')));\n"
    "  renderGoldList(g);\n"
    "  draw(stale?null:s.lms);\n"
    "}\n"
    "async function poll(){\n"
    "  try{\n"
    "    const r=await fetch('/state',{cache:'no-store'});\n"
    "    if(!r.ok)throw new Error(r.status);\n"
    "    render(await r.json());\n"
    "  }catch(e){\n"
    "    txt('state','OFFLINE');\n"
    "    draw(null);\n"
    "  }\n"
    "}\n"
    "let lastCalState='IDLE';\n"
    "let lastGoldKey=null;\n"
    "function renderGoldList(g){\n"
    "  const saved=g.saved||[];\n"
    "  const key=saved.join('\\n');\n"
    "  if(key===lastGoldKey)return;\n"
    "  const sel=$('gold-list');\n"
    "  const previous=sel.value;\n"
    "  lastGoldKey=key;\n"
    "  sel.textContent='';\n"
    "  if(!saved.length){\n"
    "    const o=document.createElement('option');\n"
    "    o.value='';o.textContent='No saved standards';o.disabled=true;o.selected=true;\n"
    "    sel.appendChild(o);\n"
    "    return;\n"
    "  }\n"
    "  for(let i=0;i<saved.length;i++){\n"
    "    const o=document.createElement('option');\n"
    "    o.value=saved[i];o.textContent=saved[i];\n"
    "    sel.appendChild(o);\n"
    "  }\n"
    "  if(saved.indexOf(previous)>=0)sel.value=previous;\n"
    "  else if(g.name&&saved.indexOf(g.name)>=0)sel.value=g.name;\n"
    "  else sel.value=saved[0];\n"
    "}\n"
    "async function postGold(path,body){\n"
    "  const r=await fetch(path,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});\n"
    "  return await r.json();\n"
    "}\n"
    "$('cal').addEventListener('click',async()=>{\n"
    "  const stopping=lastCalState==='COUNTDOWN'||lastCalState==='RECORDING';\n"
    "  txt('cal-status',stopping?'Stopping...':'Starting...');\n"
    "  try{\n"
    "    const r=await fetch('/calibrate',{method:'POST',cache:'no-store'});\n"
    "    if(!r.ok)throw new Error(r.status);\n"
    "  }catch(e){\n"
    "    txt('cal-status','Calibration request failed.');\n"
    "  }\n"
    "});\n"
    "$('gold-save').addEventListener('click',async()=>{\n"
    "  const name=$('gold-name').value;\n"
    "  if(!name){txt('gold-msg','Enter a name first.');return;}\n"
    "  try{\n"
    "    const j=await postGold('/gold/save',{name});\n"
    "    if(j.ok){txt('gold-msg','Saved \"'+name+'\".');$('gold-name').value='';}\n"
    "    else txt('gold-msg',j.error||'Save failed.');\n"
    "  }catch(e){\n"
    "    txt('gold-msg','Request failed.');\n"
    "  }\n"
    "});\n"
    "$('gold-load').addEventListener('click',async()=>{\n"
    "  const name=$('gold-list').value;\n"
    "  if(!name){txt('gold-msg','No saved standard selected.');return;}\n"
    "  try{\n"
    "    const j=await postGold('/gold/load',{name});\n"
    "    if(j.ok)txt('gold-msg','Loaded \"'+name+'\".');\n"
    "    else txt('gold-msg',j.error||'Load failed.');\n"
    "  }catch(e){\n"
    "    txt('gold-msg','Request failed.');\n"
    "  }\n"
    "});\n"
    "poll();\n"
    "setInterval(poll,250);\n"
    "</script>\n"
    "</body>\n"
    "</html>\n";

namespace {

constexpr size_t kJsonSize = 6144;
constexpr size_t kGoldBodySize = 160;
char s_json[kJsonSize];

const char* state_name(SquatState state) {
    switch (state) {
        case SQUAT_STANDING:
            return "STANDING";
        case SQUAT_DESCENDING:
            return "DESCENDING";
        case SQUAT_BOTTOM:
            return "BOTTOM";
        case SQUAT_ASCENDING:
            return "ASCENDING";
        case SQUAT_NO_POSE:
        default:
            return "NO_POSE";
    }
}

double r2(float v) {
    return static_cast<double>(std::round(v * 100.f) / 100.f);
}

void add_faults(cJSON* parent, const char* name, uint8_t bits) {
    cJSON* arr = cJSON_AddArrayToObject(parent, name);
    if ((bits & FAULT_SHALLOW) != 0) {
        cJSON_AddItemToArray(arr, cJSON_CreateString("SHALLOW"));
    }
    if ((bits & FAULT_TORSO_LEAN) != 0) {
        cJSON_AddItemToArray(arr, cJSON_CreateString("TORSO_LEAN"));
    }
    if ((bits & FAULT_ASYMMETRY) != 0) {
        cJSON_AddItemToArray(arr, cJSON_CreateString("ASYMMETRY"));
    }
}

const char* cal_name(SquatCalState state) {
    switch (state) {
        case SQUAT_CAL_COUNTDOWN:
            return "COUNTDOWN";
        case SQUAT_CAL_RECORDING:
            return "RECORDING";
        case SQUAT_CAL_READY:
            return "READY";
        case SQUAT_CAL_IDLE:
        default:
            return "IDLE";
    }
}

void add_gold_faults(cJSON* parent, const char* name, uint8_t bits) {
    cJSON* arr = cJSON_AddArrayToObject(parent, name);
    if ((bits & GOLD_FAULT_DEPTH) != 0) {
        cJSON_AddItemToArray(arr, cJSON_CreateString("DEPTH"));
    }
    if ((bits & GOLD_FAULT_TORSO) != 0) {
        cJSON_AddItemToArray(arr, cJSON_CreateString("TORSO"));
    }
    if ((bits & GOLD_FAULT_ASYM) != 0) {
        cJSON_AddItemToArray(arr, cJSON_CreateString("ASYM"));
    }
}

void read_link(char* ip, size_t ip_len, int* rssi) {
    strncpy(ip, "0.0.0.0", ip_len - 1);
    ip[ip_len - 1] = '\0';

    const char* keys[2] = {"WIFI_STA_DEF", "WIFI_AP_DEF"};
    for (int i = 0; i < 2; i++) {
        esp_netif_t* netif = esp_netif_get_handle_from_ifkey(keys[i]);
        esp_netif_ip_info_t info;
        if (netif != nullptr && esp_netif_get_ip_info(netif, &info) == ESP_OK &&
            info.ip.addr != 0) {
            esp_ip4addr_ntoa(&info.ip, ip, static_cast<int>(ip_len));
            break;
        }
    }

    wifi_ap_record_t ap;
    if (esp_wifi_sta_get_ap_info(&ap) == ESP_OK) {
        *rssi = ap.rssi;
    } else {
        *rssi = 0;
    }
}

esp_err_t index_get(httpd_req_t* req) {
    httpd_resp_set_type(req, "text/html");
    httpd_resp_set_hdr(req, "Cache-Control", "no-cache");
    return httpd_resp_send(req, kIndexHtml, HTTPD_RESP_USE_STRLEN);
}

esp_err_t favicon_get(httpd_req_t* req) {
    httpd_resp_set_status(req, "204 No Content");
    return httpd_resp_send(req, nullptr, 0);
}

esp_err_t state_get(httpd_req_t* req) {
    SquatSnapshot snap;
    if (!squat_state_snapshot(&snap)) {
        httpd_resp_set_status(req, "503 Service Unavailable");
        httpd_resp_set_type(req, "text/plain");
        return httpd_resp_send(req, "snapshot busy\n", HTTPD_RESP_USE_STRLEN);
    }

    const uint32_t now_ms = static_cast<uint32_t>(esp_timer_get_time() / 1000);
    char ip[16];
    int rssi = 0;
    read_link(ip, sizeof(ip), &rssi);

    cJSON* root = cJSON_CreateObject();
    if (root == nullptr) {
        httpd_resp_send_err(req, HTTPD_500_INTERNAL_SERVER_ERROR, "no memory");
        return ESP_FAIL;
    }

    cJSON_AddNumberToObject(root, "seq", snap.seq);
    cJSON_AddNumberToObject(root, "uptime_ms", now_ms);
    cJSON_AddStringToObject(root, "state", state_name(snap.out.state));
    cJSON_AddNumberToObject(root, "reps", snap.out.reps);
    cJSON_AddNumberToObject(root, "knee", r2(snap.out.knee));
    cJSON_AddNumberToObject(root, "hip", r2(snap.out.hip));
    cJSON_AddNumberToObject(root, "torso", r2(snap.out.torso));
    cJSON_AddNumberToObject(root, "asym", r2(snap.out.asym));
    cJSON_AddNumberToObject(root, "conf", r2(snap.out.conf));
    add_faults(root, "faults", snap.out.faults);
    cJSON_AddNumberToObject(root, "min_knee_rep", r2(snap.out.min_knee_rep));
    cJSON_AddNumberToObject(root, "msgs", snap.msgs);
    cJSON_AddNumberToObject(root, "errors", snap.errors);
    cJSON_AddNumberToObject(root, "last_age_ms",
                            snap.msgs == 0 ? 600000u : now_ms - snap.last_msg_ms);
    cJSON_AddStringToObject(root, "ip", ip);
    cJSON_AddNumberToObject(root, "rssi", rssi);

    cJSON* lms = cJSON_AddArrayToObject(root, "lms");
    for (int i = 0; i < 33; i++) {
        cJSON* point = cJSON_CreateArray();
        cJSON_AddItemToArray(point, cJSON_CreateNumber(r2(snap.lms[i][0])));
        cJSON_AddItemToArray(point, cJSON_CreateNumber(r2(snap.lms[i][1])));
        cJSON_AddItemToArray(point, cJSON_CreateNumber(r2(snap.lms[i][2])));
        cJSON_AddItemToArray(lms, point);
    }

    cJSON* events = cJSON_AddArrayToObject(root, "events");
    for (uint8_t i = 0; i < snap.out.event_count; i++) {
        const SquatEvent& event = snap.out.events[i];
        cJSON* item = cJSON_CreateObject();
        cJSON_AddNumberToObject(item, "t", event.t_ms);
        add_faults(item, "faults", event.faults);
        cJSON_AddNumberToObject(item, "knee", r2(event.knee));
        cJSON_AddNumberToObject(item, "torso", r2(event.torso));
        cJSON_AddNumberToObject(item, "asym", r2(event.asym));
        cJSON_AddItemToArray(events, item);
    }

    cJSON* cal = cJSON_AddObjectToObject(root, "cal");
    cJSON_AddStringToObject(cal, "state", cal_name(snap.out.cal_state));
    cJSON_AddNumberToObject(cal, "reps", snap.out.cal_reps);
    cJSON_AddNumberToObject(cal, "required", kGoldReps);
    cJSON_AddNumberToObject(cal, "remaining_ms", snap.out.cal_remaining_ms);

    cJSON* gold = cJSON_AddObjectToObject(root, "gold");
    cJSON_AddBoolToObject(gold, "valid", snap.out.gold.valid);
    cJSON_AddStringToObject(gold, "name", snap.gold_catalog.active);
    cJSON_AddNumberToObject(gold, "reps", snap.out.gold.reps);
    cJSON_AddNumberToObject(gold, "min_knee", r2(snap.out.gold.min_knee));
    cJSON_AddNumberToObject(gold, "torso", r2(snap.out.gold.torso));
    cJSON_AddNumberToObject(gold, "asym", r2(snap.out.gold.asym));
    cJSON* saved = cJSON_AddArrayToObject(gold, "saved");
    for (uint8_t i = 0; i < snap.gold_catalog.count && i < kGoldMaxProfiles; i++) {
        cJSON_AddItemToArray(saved, cJSON_CreateString(snap.gold_catalog.names[i]));
    }

    cJSON* verdict = cJSON_AddObjectToObject(root, "verdict");
    cJSON_AddBoolToObject(verdict, "valid", snap.out.verdict.valid);
    cJSON_AddBoolToObject(verdict, "good", snap.out.verdict.good);
    add_gold_faults(verdict, "faults", snap.out.verdict.faults);
    cJSON_AddNumberToObject(verdict, "min_knee", r2(snap.out.verdict.min_knee));
    cJSON_AddNumberToObject(verdict, "torso", r2(snap.out.verdict.torso));
    cJSON_AddNumberToObject(verdict, "asym", r2(snap.out.verdict.asym));

    const bool printed = cJSON_PrintPreallocated(root, s_json, sizeof(s_json), 0) == 1;
    cJSON_Delete(root);
    if (!printed) {
        ESP_LOGE(TAG, "HTTP: /state JSON exceeds %u bytes", (unsigned)kJsonSize);
        httpd_resp_send_err(req, HTTPD_500_INTERNAL_SERVER_ERROR, "state too large");
        return ESP_FAIL;
    }

    httpd_resp_set_type(req, "application/json");
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    return httpd_resp_send(req, s_json, HTTPD_RESP_USE_STRLEN);
}

bool read_json_body(httpd_req_t* req, char* buf, size_t cap) {
    if (req->content_len >= cap) {
        return false;
    }
    size_t got = 0;
    while (got < req->content_len) {
        const int ret = httpd_req_recv(req, buf + got, req->content_len - got);
        if (ret == HTTPD_SOCK_ERR_TIMEOUT) {
            continue;
        }
        if (ret <= 0) {
            return false;
        }
        got += static_cast<size_t>(ret);
    }
    buf[got] = '\0';
    return true;
}

esp_err_t send_json(httpd_req_t* req, const char* status, const char* body) {
    if (status != nullptr) {
        httpd_resp_set_status(req, status);
    }
    httpd_resp_set_type(req, "application/json");
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    return httpd_resp_sendstr(req, body);
}

constexpr char kNameError[] = "name must be 1-23 letters, digits, spaces, - or _";

esp_err_t calibrate_post(httpd_req_t* req) {
    if (!squat_state_toggle_calibration()) {
        return send_json(req, "503 Service Unavailable", "{\"error\":\"busy\"}");
    }
    return send_json(req, nullptr, "{\"ok\":true}");
}

typedef GoldOpResult (*GoldOp)(const char*);

esp_err_t gold_post(httpd_req_t* req, GoldOp op) {
    if (req->content_len >= kGoldBodySize) {
        return send_json(req, "413 Payload Too Large", "{\"error\":\"body too large\"}");
    }
    char body[kGoldBodySize];
    if (!read_json_body(req, body, sizeof(body))) {
        return send_json(req, "400 Bad Request", "{\"error\":\"invalid JSON\"}");
    }
    cJSON* root = cJSON_Parse(body);
    if (root == nullptr) {
        return send_json(req, "400 Bad Request", "{\"error\":\"invalid JSON\"}");
    }

    const cJSON* name_item = cJSON_GetObjectItemCaseSensitive(root, "name");
    GoldOpResult result = GOLD_OP_INVALID_NAME;
    if (cJSON_IsString(name_item) && name_item->valuestring != nullptr) {
        result = op(name_item->valuestring);
    }
    cJSON_Delete(root);

    switch (result) {
        case GOLD_OP_OK:
            return send_json(req, nullptr, "{\"ok\":true}");
        case GOLD_OP_NO_STANDARD:
            return send_json(req, "409 Conflict",
                             "{\"error\":\"no gold standard until 5 reps are recorded\"}");
        case GOLD_OP_NOT_FOUND:
            return send_json(req, "404 Not Found",
                             "{\"error\":\"saved gold standard not found\"}");
        case GOLD_OP_FULL:
            return send_json(req, "409 Conflict", "{\"error\":\"saved gold list is full\"}");
        case GOLD_OP_BUSY:
            return send_json(req, "503 Service Unavailable", "{\"error\":\"busy\"}");
        case GOLD_OP_IO_ERROR:
            return send_json(req, "500 Internal Server Error",
                             "{\"error\":\"NVS write failed\"}");
        case GOLD_OP_INVALID_NAME:
        default: {
            char msg[128];
            snprintf(msg, sizeof(msg), "{\"error\":\"%s\"}", kNameError);
            return send_json(req, "400 Bad Request", msg);
        }
    }
}

esp_err_t gold_save_post(httpd_req_t* req) { return gold_post(req, squat_state_save_gold); }

esp_err_t gold_load_post(httpd_req_t* req) { return gold_post(req, squat_state_load_gold); }

}  // namespace

void http_status_start() {
    httpd_config_t config = HTTPD_DEFAULT_CONFIG();
    config.server_port = 80;
    config.lru_purge_enable = true;

    httpd_handle_t server = nullptr;
    if (httpd_start(&server, &config) != ESP_OK) {
        printf("HTTP: server start failed\n");
        return;
    }

    httpd_uri_t index_uri = {"/", HTTP_GET, index_get, nullptr};
    httpd_uri_t state_uri = {"/state", HTTP_GET, state_get, nullptr};
    httpd_uri_t favicon_uri = {"/favicon.ico", HTTP_GET, favicon_get, nullptr};
    httpd_uri_t calibrate_uri = {"/calibrate", HTTP_POST, calibrate_post, nullptr};
    httpd_uri_t gold_save_uri = {"/gold/save", HTTP_POST, gold_save_post, nullptr};
    httpd_uri_t gold_load_uri = {"/gold/load", HTTP_POST, gold_load_post, nullptr};

    httpd_register_uri_handler(server, &index_uri);
    httpd_register_uri_handler(server, &state_uri);
    httpd_register_uri_handler(server, &favicon_uri);
    httpd_register_uri_handler(server, &calibrate_uri);
    httpd_register_uri_handler(server, &gold_save_uri);
    httpd_register_uri_handler(server, &gold_load_uri);
    printf("HTTP: status page on port 80\n");
}
