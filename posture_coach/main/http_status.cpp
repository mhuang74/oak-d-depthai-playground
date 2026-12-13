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
    "poll();\n"
    "setInterval(poll,250);\n"
    "</script>\n"
    "</body>\n"
    "</html>\n";

namespace {

constexpr size_t kJsonSize = 4096;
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

    httpd_register_uri_handler(server, &index_uri);
    httpd_register_uri_handler(server, &state_uri);
    httpd_register_uri_handler(server, &favicon_uri);
    printf("HTTP: status page on port 80\n");
}
