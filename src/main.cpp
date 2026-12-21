#include "backend.h"
#include <adwaita.h>
#include <json-glib/json-glib.h>
#include <gtk/gtk.h>
#include <glib/gi18n.h>
#include <libintl.h>
#include <algorithm>
#include <clocale>
#include <array>
#include <string>
#include <vector>
#include <thread>
#include <functional>
#include <iomanip>
#include <sstream>
#include <unistd.h>

namespace {
constexpr const char* APP_ID = "com.parchlinux.DriverManager";
struct Profile { guint id{}; std::string category, name, description, module, packages; bool installed{}, fully_installed{}, installable{}, service_active{}, module_disabled{}, module_loaded{}, module_toggle_safe{}; };
struct AppState {
    GtkApplication* app{};
    AdwApplicationWindow* window{};
    AdwOverlaySplitView* split{};
    AdwWindowTitle* content_title{};
    GtkListBox* sidebar{};
    GtkStack* stack{};
    GtkProgressBar* progress{};
    GtkTextBuffer* log_buffer{};
    GtkListBox* backup_list{};
    std::string selected_backup;
    std::vector<Profile> profiles;
    std::vector<AdwActionRow*> sidebar_rows;
    std::array<std::string,11> sidebar_subtitles;
    bool busy{};
    bool refreshing{};
    bool refresh_pending{};
    bool database_busy{};
    bool shutting_down{};
    std::string database_summary{"Checking hardware ID databases..."};
    bool authorizing{};
    bool planning{};
    bool admin_authorized{};
    GtkWidget* authorization_button{};
    guint authorization_timeout{};
    guint pulse_id{};
    std::string logs;
};
AppState state;
GKeyFile* preferences=nullptr;
std::string preference_path;
std::string pref(const char* key,const char* fallback){GError* e=nullptr;gchar* v=preferences?g_key_file_get_string(preferences,"General",key,&e):nullptr;if(e)g_error_free(e);if(!v)return fallback;std::string out=v;g_free(v);return out;}
void save_pref(const char* key,const char* value){if(!preferences)return;g_key_file_set_string(preferences,"General",key,value);gsize n=0;gchar* data=g_key_file_to_data(preferences,&n,nullptr);gchar* dir=g_path_get_dirname(preference_path.c_str());g_mkdir_with_parents(dir,0700);g_file_set_contents(preference_path.c_str(),data,static_cast<gssize>(n),nullptr);g_free(dir);g_free(data);}
void apply_theme(){const auto theme=pref("theme","auto");auto* manager=adw_style_manager_get_default();adw_style_manager_set_color_scheme(manager,theme=="dark"?ADW_COLOR_SCHEME_FORCE_DARK:theme=="light"?ADW_COLOR_SCHEME_FORCE_LIGHT:ADW_COLOR_SCHEME_DEFAULT);}

JsonNode* parse_json(char* raw) {
    if (!raw) return nullptr;
    JsonParser* parser=json_parser_new(); GError* error=nullptr;
    const gboolean ok=json_parser_load_from_data(parser,raw,-1,&error);
    pdm_free_string(raw);
    if (!ok) { if(error) g_error_free(error); g_object_unref(parser); return nullptr; }
    JsonNode* root=json_node_copy(json_parser_get_root(parser)); g_object_unref(parser); return root;
}
std::string member(JsonObject* o,const char* key,const char* fallback="Unknown") {
    if(!o||!json_object_has_member(o,key)||json_object_get_member(o,key)==nullptr)return fallback;
    JsonNode* n=json_object_get_member(o,key); if(JSON_NODE_HOLDS_NULL(n))return fallback;
    if(JSON_NODE_HOLDS_VALUE(n)) { if(json_node_get_value_type(n)==G_TYPE_STRING)return json_node_get_string(n); if(json_node_get_value_type(n)==G_TYPE_BOOLEAN)return json_node_get_boolean(n)?"true":"false"; if(json_node_get_value_type(n)==G_TYPE_INT64||json_node_get_value_type(n)==G_TYPE_INT)return std::to_string(json_node_get_int(n)); if(json_node_get_value_type(n)==G_TYPE_DOUBLE)return std::to_string(json_node_get_double(n)); }
    return fallback;
}
void log_line(const std::string& text) {
    GDateTime* now=g_date_time_new_now_local();gchar* stamp=g_date_time_format(now,"[%H:%M:%S] ");g_date_time_unref(now);state.logs+=(stamp?stamp:"")+text+"\n";if(state.logs.size()>65536){auto pos=state.logs.find('\n',state.logs.size()-32768);if(pos!=std::string::npos)state.logs.erase(0,pos+1);}
    if(!state.log_buffer){g_free(stamp);return;} GtkTextIter end;gtk_text_buffer_get_end_iter(state.log_buffer,&end);
    gtk_text_buffer_insert(state.log_buffer,&end,stamp?stamp:"",-1);gtk_text_buffer_insert(state.log_buffer,&end,text.c_str(),-1);gtk_text_buffer_insert(state.log_buffer,&end,"\n",1);g_free(stamp);
}
void toast(const std::string& text) {
    AdwToastOverlay* overlay=ADW_TOAST_OVERLAY(gtk_widget_get_parent(GTK_WIDGET(state.split)));
    if(overlay)adw_toast_overlay_add_toast(overlay,adw_toast_new(text.c_str()));
}
void set_busy(bool busy) { state.busy=busy;gtk_widget_set_visible(GTK_WIDGET(state.progress),busy);if(busy){gtk_progress_bar_pulse(state.progress);if(!state.pulse_id)state.pulse_id=g_timeout_add(100,+[](gpointer)->gboolean{if(!state.busy){state.pulse_id=0;return G_SOURCE_REMOVE;}gtk_progress_bar_pulse(state.progress);return G_SOURCE_CONTINUE;},nullptr);}else if(state.pulse_id){g_source_remove(state.pulse_id);state.pulse_id=0;} }
void show_result(char* raw,const std::string& success_prefix) {
    JsonNode* node=parse_json(raw); if(!node||!JSON_NODE_HOLDS_OBJECT(node)){toast(_("Unable to read operation result"));if(node)json_node_unref(node);set_busy(false);return;}
    JsonObject* o=json_node_get_object(node);bool ok=json_object_get_boolean_member(o,"ok");std::string message=member(o,"message",_("Unknown result"));
    log_line((ok?"✓ ":"✗ ")+message);toast((ok?success_prefix:std::string(_("Operation failed: ")))+message);json_node_unref(node);set_busy(false);
}
void refresh_all();
void refresh_backups();
void reset_admin_authorization(){
    state.admin_authorized=false;
    state.authorization_timeout=0;
    if(state.authorization_button){
        gtk_button_set_icon_name(GTK_BUTTON(state.authorization_button),"changes-prevent-symbolic");
        gtk_widget_set_tooltip_text(state.authorization_button,_("Authorize administrative operations for a short time"));
        gtk_widget_set_sensitive(state.authorization_button,TRUE);
    }
}
void authorize_admin_session(){
    if(g_getenv("FLATPAK_ID")||g_getenv("APPDIR")){toast(_("Portable builds use per-operation Polkit authentication; one-time unlock requires the native package."));return;}
    if(state.authorizing||state.admin_authorized)return;
    state.authorizing=true;
    if(state.authorization_button)gtk_widget_set_sensitive(state.authorization_button,FALSE);
    const std::string pid=std::to_string(static_cast<long long>(getpid()));
    std::thread([pid](){
        std::vector<std::string> args={"pkcheck","--action-id","org.parchlinux.drivermanager.manage","--process",pid,"--detail","program","/usr/lib/parch-driver-manager/pdm-privileged-helper","--allow-user-interaction"};
        std::vector<const gchar*> argv;
        for(const auto& arg:args)argv.push_back(arg.c_str());
        argv.push_back(nullptr);
        GError* error=nullptr;
        GSubprocess* process=g_subprocess_newv(argv.data(),static_cast<GSubprocessFlags>(G_SUBPROCESS_FLAGS_STDOUT_PIPE|G_SUBPROCESS_FLAGS_STDERR_PIPE),&error);
        bool success=false;
        std::string detail;
        if(process){
            gchar* output=nullptr;
            gchar* diagnostic=nullptr;
            const gboolean communicated=g_subprocess_communicate_utf8(process,nullptr,nullptr,&output,&diagnostic,&error);
            success=communicated&&g_subprocess_get_successful(process);
            if(!success&&diagnostic&&*diagnostic)detail=diagnostic;
            if(output)g_free(output);
            if(diagnostic)g_free(diagnostic);
            g_object_unref(process);
        }
        if(error){if(detail.empty())detail=error->message;g_error_free(error);}
        struct AuthResult{bool success;std::string detail;};
        auto* result=new AuthResult{success,detail};
        g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer data)->gboolean{
            auto* result=static_cast<AuthResult*>(data);
            state.authorizing=false;
            if(result->success){
                state.admin_authorized=true;
                if(state.authorization_button){
                    gtk_button_set_icon_name(GTK_BUTTON(state.authorization_button),"changes-allow-symbolic");
                    gtk_widget_set_tooltip_text(state.authorization_button,_("Administrative authorization active temporarily"));
                    gtk_widget_set_sensitive(state.authorization_button,FALSE);
                }
                if(state.authorization_timeout)g_source_remove(state.authorization_timeout);
                state.authorization_timeout=g_timeout_add_seconds(240,+[](gpointer)->gboolean{reset_admin_authorization();return G_SOURCE_REMOVE;},nullptr);
                toast(_("Administrative operations are temporarily authorized"));
                log_line(_("Temporary administrative authorization granted by Polkit"));
            }else{
                if(state.authorization_button)gtk_widget_set_sensitive(state.authorization_button,TRUE);
                const std::string message=result->detail.empty()?_("Authentication was cancelled or Polkit is unavailable"):result->detail;
                toast(std::string(_("Authorization failed: "))+message);
                log_line(std::string(_("Administrative authorization failed: "))+message);
            }
            delete result;
            return G_SOURCE_REMOVE;
        },result,nullptr);
    }).detach();
}

void refresh_hardware_databases(bool force){
    if(state.shutting_down||state.database_busy)return;
    state.database_busy=true;
    std::thread([force](){
        char* raw=pdm_database_refresh_json(force?1:0);
        char* extended=pdm_device_database_refresh_json(force?1:0);
        struct DbResult{char* raw;char* extended;bool force;};
        auto* result=new DbResult{raw,extended,force};
        g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer data)->gboolean{
            auto* result=static_cast<DbResult*>(data);
            state.database_busy=false;
            if(state.shutting_down){
                pdm_free_string(result->raw);
                pdm_free_string(result->extended);
                delete result;
                return G_SOURCE_REMOVE;
            }
            JsonNode* node=parse_json(result->raw);
            JsonNode* extended_node=parse_json(result->extended);
            if(!node||!JSON_NODE_HOLDS_OBJECT(node)){
                if(node)json_node_unref(node);
                if(extended_node)json_node_unref(extended_node);
                log_line(_("Hardware database update returned invalid data"));
                toast(_("Unable to update hardware databases"));
                delete result;
                return G_SOURCE_REMOVE;
            }
            JsonObject* object=json_node_get_object(node);
            JsonObject* extra=extended_node&&JSON_NODE_HOLDS_OBJECT(extended_node)?json_node_get_object(extended_node):nullptr;
            const bool base_ok=json_object_get_boolean_member(object,"ok");
            const bool extra_ok=extra?json_object_get_boolean_member(extra,"ok"):false;
            const bool ok=base_ok&&extra_ok;
            const bool updated=(json_object_has_member(object,"updated")&&json_object_get_boolean_member(object,"updated"))
                ||(extra&&json_object_has_member(extra,"updated")&&json_object_get_boolean_member(extra,"updated"));
            const std::string message=member(object,"message",_("Hardware database status unavailable"));
            const std::string extra_message=extra?member(extra,"message",_("Extended hardware database status unavailable")):_("Extended hardware database status unavailable");
            JsonObject* pci=json_object_get_object_member(object,"pci");
            JsonObject* usb=json_object_get_object_member(object,"usb");
            auto database_info=[](JsonObject* item)->std::string{
                if(!item)return _("Unknown");
                if(member(item,"available")!="true")return _("Not cached");
                return member(item,"size_bytes","0")+" bytes";
            };
            auto extra_info=[&](const char* key)->std::string{
                return extra?database_info(json_object_get_object_member(extra,key)):_("Unknown");
            };
            state.database_summary=std::string("PCI: ")+database_info(pci)
                +" • USB: "+database_info(usb)
                +" • PNP: "+extra_info("pnp")
                +" • IAB: "+extra_info("iab")
                +" • IEEE OUI: "+extra_info("oui");
            log_line(std::string(ok?"✓ ":"✗ ")+message+" "+extra_message);
            if(!ok)toast(std::string(_("Database update incomplete: "))+message+" "+extra_message);
            else if(updated||result->force)toast(message+" "+extra_message);
            refresh_all();
            json_node_unref(node);
            if(extended_node)json_node_unref(extended_node);
            delete result;
            return G_SOURCE_REMOVE;
        },result,nullptr);
    }).detach();
}
void run_async(std::function<char*()> work,const std::string& prefix,bool refresh){
    if(state.busy)return;set_busy(true);
    std::thread([work=std::move(work),prefix,refresh](){char* raw=work();struct Result{char* raw;std::string prefix;bool refresh;};auto* data=new Result{raw,prefix,refresh};g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer ptr)->gboolean{auto* r=static_cast<Result*>(ptr);show_result(r->raw,r->prefix);if(r->refresh)refresh_all();else if(state.backup_list)refresh_backups();delete r;return G_SOURCE_REMOVE;},data,nullptr);}).detach();
}
void run_profile(const char* action,guint id) {
    if(state.busy)return;log_line(std::string(_("Running "))+action+"...");std::string op=action;
    run_async([op,id](){return pdm_operation_json(op.c_str(),id);},op=="install"?_("Installed: "):_("Completed: "),true);
}
void present_operation_confirmation(const std::string& title,const std::string& body,const std::string& action,guint id,const std::string& packages){
    std::string details=body;
    if(!packages.empty())details+="\n\n"+std::string(_("Resolved package transaction:"))+"\n"+packages;
    else details+="\n\n"+std::string(_("No package changes are required."));
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",title.c_str());
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",details.c_str());
    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Continue"),GTK_RESPONSE_ACCEPT,nullptr);
    struct Payload{std::string action;guint id;};
    auto* payload=new Payload{action,id};
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data){
        auto* payload=static_cast<Payload*>(data);
        if(response==GTK_RESPONSE_ACCEPT)run_profile(payload->action.c_str(),payload->id);
        delete payload;
        gtk_window_destroy(GTK_WINDOW(dialog));
    }),payload);
    gtk_window_present(GTK_WINDOW(dialog));
}
void confirm_action(GtkWindow*,const char* title,const char* body,const char* action,guint id){
    if(state.busy||state.planning)return;
    state.planning=true;
    const std::string title_text=title;
    const std::string body_text=body;
    const std::string action_text=action;
    std::thread([title_text,body_text,action_text,id](){
        char* raw=pdm_operation_plan_json(action_text.c_str(),id);
        struct PlanResult{char* raw;std::string title;std::string body;std::string action;guint id;};
        auto* result=new PlanResult{raw,title_text,body_text,action_text,id};
        g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer data)->gboolean{
            auto* result=static_cast<PlanResult*>(data);
            state.planning=false;
            JsonNode* node=parse_json(result->raw);
            if(!node||!JSON_NODE_HOLDS_OBJECT(node)){
                if(node)json_node_unref(node);
                toast(_("Unable to create a package transaction preview"));
                delete result;
                return G_SOURCE_REMOVE;
            }
            JsonObject* object=json_node_get_object(node);
            if(!json_object_get_boolean_member(object,"ok")){
                toast(std::string(_("Cannot continue: "))+member(object,"message",_("Package transaction could not be resolved")));
                json_node_unref(node);
                delete result;
                return G_SOURCE_REMOVE;
            }
            std::string packages;
            JsonArray* array=json_object_get_array_member(object,"packages");
            if(array){
                const guint count=json_array_get_length(array);
                const guint shown=std::min(count,40u);
                for(guint i=0;i<shown;++i){
                    if(i)packages+="\n";
                    packages+=json_array_get_string_element(array,i);
                }
                if(count>shown)packages+="\n… "+std::to_string(count-shown)+" "+_("additional packages");
            }
            present_operation_confirmation(result->title,result->body,result->action,result->id,packages);
            json_node_unref(node);
            delete result;
            return G_SOURCE_REMOVE;
        },result,nullptr);
    }).detach();
}
void confirm_backup(const char* action,const std::string& path){const bool restore=std::string(action)=="restore";GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",restore?_("Restore this backup?") :_("Delete this backup?"));gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",restore?_("Verified driver packages and managed Wi-Fi module settings will be restored. A reboot may be required.") :_("This backup folder will be permanently deleted."));gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,restore?_("Restore"):_("Delete"),GTK_RESPONSE_ACCEPT,nullptr);struct Payload{std::string action,path;};auto* p=new Payload{action,path};g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* d,int response,gpointer data){auto* p=static_cast<Payload*>(data);if(response==GTK_RESPONSE_ACCEPT){auto action=p->action;auto path=p->path;run_async([action,path](){return pdm_backup_action_json(action.c_str(),path.c_str());},action=="restore"?_("Restored: "):_("Deleted: "),false);}delete p;gtk_window_destroy(GTK_WINDOW(d));}),p);gtk_window_present(GTK_WINDOW(dialog));}
GtkWidget* page_shell() {
    GtkWidget* scroll=gtk_scrolled_window_new();gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(scroll),GTK_POLICY_NEVER,GTK_POLICY_AUTOMATIC);
    GtkWidget* clamp=adw_clamp_new();adw_clamp_set_maximum_size(ADW_CLAMP(clamp),840);gtk_widget_set_margin_top(clamp,16);gtk_widget_set_margin_bottom(clamp,16);gtk_widget_set_margin_start(clamp,12);gtk_widget_set_margin_end(clamp,12);gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll),clamp);
    GtkWidget* box=gtk_box_new(GTK_ORIENTATION_VERTICAL,18);gtk_widget_set_vexpand(box,FALSE);adw_clamp_set_child(ADW_CLAMP(clamp),box);g_object_set_data(G_OBJECT(scroll),"page-box",box);return scroll;
}
void add_status_row(GtkWidget* group,const std::string& title,const std::string& subtitle,bool ok=true) {
    GtkWidget* row=adw_action_row_new();adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),title.c_str());adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
    GtkWidget* icon=gtk_image_new_from_icon_name(ok?"emblem-ok-symbolic":"dialog-warning-symbolic");gtk_widget_add_css_class(icon,ok?"success-icon":"warning-icon");adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),row);
}
std::vector<Profile> load_profiles(char* raw) {
    std::vector<Profile> out;JsonNode* root=parse_json(raw);if(!root||!JSON_NODE_HOLDS_ARRAY(root)){if(root)json_node_unref(root);return out;}
    JsonArray* arr=json_node_get_array(root);for(guint i=0;i<json_array_get_length(arr);++i){JsonObject* o=json_array_get_object_element(arr,i);Profile p;p.id=static_cast<guint>(json_object_get_int_member(o,"id"));p.category=member(o,"category");p.name=member(o,"name");p.description=member(o,"description");p.module=member(o,"module","");p.installed=json_object_get_boolean_member(o,"installed");p.fully_installed=json_object_get_boolean_member(o,"fully_installed");p.installable=json_object_get_boolean_member(o,"installable");p.service_active=json_object_get_boolean_member(o,"service_active");p.module_disabled=json_object_get_boolean_member(o,"module_disabled");p.module_loaded=json_object_get_boolean_member(o,"module_loaded");p.module_toggle_safe=json_object_get_boolean_member(o,"module_toggle_safe");if(json_object_has_member(o,"packages")){JsonArray* a=json_object_get_array_member(o,"packages");for(guint j=0;j<json_array_get_length(a);++j){if(j)p.packages+=" ";p.packages+=json_array_get_string_element(a,j);}}out.push_back(std::move(p));}json_node_unref(root);return out;
}
void profile_page(const char* category,const char* title,const char* description,JsonObject* root) {
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    auto has_installed_profile=[&](const char* wanted){return std::any_of(state.profiles.begin(),state.profiles.end(),[&](const Profile& p){return p.category==wanted&&p.fully_installed;});};
    const bool network_stack=has_installed_profile("Network");
    const bool bluetooth_stack=has_installed_profile("Bluetooth");
    guint device_count=0;
    if(root){
        JsonArray* devices=json_object_get_array_member(root,"devices");
        GtkWidget* hw=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(hw),_("Detected Hardware"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(hw),description);
        if(devices)for(guint i=0;i<json_array_get_length(devices);++i){
            JsonObject* d=json_array_get_object_element(devices,i);
            const std::string device_category=member(d,"category","");
            if(device_category!=category&&!(category==std::string("Network")&&device_category==std::string("Network Interface")))continue;
            ++device_count;
            const std::string driver=member(d,"driver",_("None"));
            std::string subtitle=std::string(_("Driver in use: "))+driver;
            const std::string bus=member(d,"bus","");
            const std::string vendor_id=member(d,"vendor_id","");
            const std::string device_id=member(d,"device_id","");
            if(!vendor_id.empty()&&!device_id.empty())subtitle+=std::string(" • ")+bus+" "+vendor_id+":"+device_id;
            const std::string revision=member(d,"revision","");
            if(!revision.empty())subtitle+=std::string(" • ")+_("Revision: ")+revision;
            const std::string subsystem_vendor=member(d,"subsystem_vendor_id","");
            const std::string subsystem_device=member(d,"subsystem_device_id","");
            if(!subsystem_vendor.empty()&&!subsystem_device.empty())subtitle+=std::string(" • ")+_("Subsystem ID: ")+subsystem_vendor+":"+subsystem_device;
            if(member(d,"module_loaded","false")=="true")subtitle+=std::string(" • ")+_("Kernel module loaded");
            else if(driver!="None"&&member(d,"driver_bound","false")=="true")subtitle+=std::string(" • ")+_("Driver bound; module state unavailable");
            if(category==std::string("Bluetooth")){
                if(member(d,"service_active","")=="false")subtitle+=std::string(" • ")+_("No Bluetooth service running");
                if(member(d,"rfkill_status","")=="soft-blocked")subtitle+=std::string(" • ")+_("Bluetooth is soft-blocked");
                if(member(d,"rfkill_status","")=="hard-blocked")subtitle+=std::string(" • ")+_("Bluetooth is hard-blocked");
            }
            const bool active=driver!="None"||(category==std::string("Network")&&network_stack)||(category==std::string("Bluetooth")&&(bluetooth_stack||member(d,"service_active","")=="true"));
            add_status_row(hw,member(d,"name"),subtitle,active);
        }
        if(device_count)gtk_box_append(GTK_BOX(box),hw);
        else{
            GtkWidget* status=adw_status_page_new();
            const char* status_title=category==std::string("GPU")?_("No GPU detected"):category==std::string("CPU")?_("No CPU detected"):category==std::string("Firmware")?_("No firmware devices detected"):category==std::string("Network")?_("No Network devices detected"):category==std::string("Audio")?_("No Audio devices detected"):category==std::string("Printer")?_("No printers detected"):category==std::string("Scanner")?_("No scanners detected"):_("No Bluetooth devices detected");
            const char* icon=category==std::string("GPU")?"computer-symbolic":category==std::string("CPU")?"computer-symbolic":category==std::string("Firmware")?"applications-system-symbolic":category==std::string("Network")?"network-wireless-symbolic":category==std::string("Audio")?"audio-card-symbolic":category==std::string("Printer")?"printer-symbolic":category==std::string("Scanner")?"scanner-symbolic":"preferences-system-bluetooth-symbolic";
            adw_status_page_set_title(ADW_STATUS_PAGE(status),status_title);
            adw_status_page_set_icon_name(ADW_STATUS_PAGE(status),icon);
            gtk_box_append(GTK_BOX(box),status);
        }
    }
    const auto count=std::count_if(state.profiles.begin(),state.profiles.end(),[&](const Profile& p){return p.category==category;});
    if(!count){
        GtkWidget* status=adw_status_page_new();
        adw_status_page_set_title(ADW_STATUS_PAGE(status),_("No profiles available"));
        adw_status_page_set_description(ADW_STATUS_PAGE(status),_("No driver profiles were found for this category."));
        adw_status_page_set_icon_name(ADW_STATUS_PAGE(status),"dialog-information-symbolic");
        gtk_box_append(GTK_BOX(box),status);
    }else{
        GtkWidget* group=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),_("Available Drivers"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(group),_("Manage driver packages for this hardware category"));
        GtkWidget* list=gtk_list_box_new();
        gtk_list_box_set_selection_mode(GTK_LIST_BOX(list),GTK_SELECTION_NONE);
        gtk_widget_add_css_class(list,"boxed-list");

        for(const auto& profile:state.profiles){
            if(profile.category!=category)continue;
            GtkWidget* row=adw_action_row_new();
            adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),profile.name.c_str());
            std::string subtitle=std::string(_(profile.description.c_str()))+(profile.installed?std::string(" • ")+(profile.fully_installed?_("Installed"):_("Partially installed")):"");
            if(!profile.module.empty())subtitle+=std::string(" • ")+(profile.module_disabled?_("Blacklisted"):profile.module_loaded?_("Module loaded"):_("Module not loaded"));
            adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
            GtkWidget* actions=gtk_box_new(GTK_ORIENTATION_HORIZONTAL,6);
            gtk_widget_set_valign(actions,GTK_ALIGN_CENTER);
            if(profile.installed){
                GtkWidget* remove=gtk_button_new_with_label(_("Remove"));
                gtk_widget_add_css_class(remove,"destructive-action");
                gtk_widget_add_css_class(remove,"pill");
                g_signal_connect_data(remove,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);confirm_action(GTK_WINDOW(state.window),_("Remove driver?"),_("This will remove the selected driver packages."),"remove",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                gtk_box_append(GTK_BOX(actions),remove);
                if(profile.fully_installed&&!profile.module.empty()&&profile.module_toggle_safe){
                    GtkWidget* toggle=gtk_button_new_with_label(profile.module_disabled?_("Enable"):_("Disable"));
                    gtk_widget_add_css_class(toggle,"pill");
                    g_signal_connect_data(toggle,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);const bool disabled=selected->module_disabled;confirm_action(GTK_WINDOW(state.window),disabled?_("Enable kernel module?"):_("Disable kernel module?"),disabled?_("The module blacklist entry will be removed and the module loaded."):_("The module will be blacklisted and unloaded."),disabled?"enable":"disable",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_box_append(GTK_BOX(actions),toggle);
                }
            }
            const bool service_only=profile.fully_installed&&!profile.service_active&&(profile.category=="Bluetooth"||profile.packages.find("networkmanager")!=std::string::npos);
            if((!profile.fully_installed&&profile.installable)||service_only){
                GtkWidget* install=gtk_button_new_with_label(service_only?_("Enable service"):profile.installed?_("Complete install"):_("Install"));
                gtk_widget_add_css_class(install,"suggested-action");
                gtk_widget_add_css_class(install,"pill");
                g_signal_connect_data(install,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);const char* body=selected->fully_installed?_("Packages are already installed. This will enable the system service."):_("Required packages will be installed using the system package manager.");confirm_action(GTK_WINDOW(state.window),_("Install driver?"),body,"install",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                gtk_box_append(GTK_BOX(actions),install);
            }else if(!profile.fully_installed&&!profile.installable){
                GtkWidget* unavailable=gtk_label_new(_("Unavailable in configured repositories"));
                gtk_widget_add_css_class(unavailable,"dim-label");
                gtk_widget_set_valign(unavailable,GTK_ALIGN_CENTER);
                gtk_widget_set_tooltip_text(unavailable,_("Some required packages are not present in configured repositories."));
                gtk_box_append(GTK_BOX(actions),unavailable);
            }
            adw_action_row_add_suffix(ADW_ACTION_ROW(row),actions);
            gtk_list_box_append(GTK_LIST_BOX(list),row);
        }
        gtk_box_append(GTK_BOX(box),group);
        gtk_box_append(GTK_BOX(box),list);
    }
    gtk_stack_add_named(state.stack,scroll,title);
}
void add_info_row(GtkWidget* group,const std::string& title,const std::string& value){
    GtkWidget* row=adw_action_row_new();
    adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),title.c_str());
    adw_action_row_set_subtitle(ADW_ACTION_ROW(row),value.c_str());
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),row);
}
std::string localized_service_status(const std::string& status){
    if(status=="active")return _("Active");
    if(status=="inactive"||status=="dead")return _("Inactive");
    if(status=="failed")return _("Failed");
    if(status=="activating")return _("Activating");
    if(status=="deactivating")return _("Deactivating");
    if(status=="reloading"||status=="refreshing")return _("Updating");
    if(status=="not-found")return _("Not found");
    return _("Unknown");
}
std::string localized_diagnostic_value(const std::string& value){
    static const char* const messages[]={
        "Available for detected installed kernels",
        "Unavailable or no DKMS modules registered",
        "Not detected",
        "Installed; no supported devices reported",
        "Installed; device query unavailable",
        "Not installed",
        "Unavailable",
        "No kernel warnings or errors in this boot",
        "Kernel journal unavailable"
    };
    for(const char* message:messages)if(value==message)return _(message);
    constexpr const char* loaded_suffix=" loaded";
    if(value.ends_with(loaded_suffix)){
        const auto count=value.substr(0,value.size()-std::char_traits<char>::length(loaded_suffix));
        gchar* translated=g_strdup_printf(_("%s loaded kernel modules"),count.c_str());
        std::string result=translated?std::string(translated):value;
        g_free(translated);
        return result;
    }
    constexpr const char* missing_prefix="Missing for: ";
    if(value.starts_with(missing_prefix))return std::string(_(missing_prefix))+value.substr(std::char_traits<char>::length(missing_prefix));
    constexpr const char* firmware_prefix="Installed; ";
    constexpr const char* firmware_suffix=" firmware device(s) reported";
    if(value.starts_with(firmware_prefix)&&value.ends_with(firmware_suffix)){
        const auto count=value.substr(std::char_traits<char>::length(firmware_prefix),
            value.size()-std::char_traits<char>::length(firmware_prefix)-std::char_traits<char>::length(firmware_suffix));
        gchar* translated=g_strdup_printf(_("Installed; %s firmware device(s) reported"),count.c_str());
        std::string result=translated?std::string(translated):value;
        g_free(translated);
        return result;
    }
    return value;
}
void info_page(JsonObject* root){
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    if(root){
        JsonObject* gpu=json_object_get_object_member(root,"gpu");
        JsonObject* sys=json_object_get_object_member(root,"system");
        GtkWidget* hw=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(hw),_("Hardware Configuration"));
        const std::string device=member(sys,"vendor","")+" "+member(sys,"model","");
        if(device!=" ")add_info_row(hw,_("Device"),device);
        add_info_row(hw,_("Processor"),member(sys,"cpu"));
        add_info_row(hw,_("GPU"),member(gpu,"vendor")+" ("+member(gpu,"model","")+")");
        add_info_row(hw,_("Memory"),member(sys,"memory"));
        gtk_box_append(GTK_BOX(box),hw);
        GtkWidget* env=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(env),_("System Environment"));
        add_info_row(env,_("Operating System"),member(sys,"os"));
        add_info_row(env,_("Kernel"),member(sys,"kernel"));
        add_info_row(env,_("Kernel Flavor"),member(sys,"kernel_flavor"));
        add_info_row(env,_("Kernel Headers"),localized_diagnostic_value(member(sys,"kernel_headers",_("Unknown"))));
        add_info_row(env,_("DKMS Status"),localized_diagnostic_value(member(sys,"dkms_status",_("Unknown"))));
        add_info_row(env,_("Initramfs Generator"),localized_diagnostic_value(member(sys,"initramfs_tool",_("Unknown"))));
        add_info_row(env,_("Hostname"),member(sys,"hostname"));
        add_info_row(env,_("Display Server"),member(sys,"session"));
        if(member(sys,"chassis","")!="")add_info_row(env,_("Chassis"),member(sys,"chassis"));
        gtk_box_append(GTK_BOX(box),env);
        GtkWidget* features=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(features),_("Platform Features"));
        add_info_row(features,_("Hybrid Graphics"),member(sys,"hybrid_graphics")=="true"?_("Enabled"):_("Disabled"));
        add_info_row(features,_("Detected GPU adapters"),member(sys,"gpu_count","0"));
        add_info_row(features,_("Hardware ID databases"),state.database_summary);
        if(member(sys,"nvidia_present")=="true"){
            add_info_row(features,_("NVIDIA PRIME Offload"),member(sys,"prime_run_available")=="true"?_("Available: prime-run is installed"):_("Install the NVIDIA PRIME package to enable render offload"));
        }else if(member(sys,"multi_gpu")=="true"){
            add_info_row(features,_("GPU Render Offload"),_("Mesa DRI_PRIME support can select a secondary GPU per application"));
        }
        const std::string secure_boot=member(sys,"secure_boot","");
        add_info_row(features,_("Secure Boot"),secure_boot=="true"?_("Enabled"):secure_boot=="false"?_("Disabled"):_("Unknown"));
        add_info_row(features,_("Firmware Update Support (fwupd)"),localized_diagnostic_value(member(sys,"fwupd_status",_("Unknown"))));
        gtk_box_append(GTK_BOX(box),features);
        GtkWidget* services=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(services),_("System Services"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(services),_("Read-only status of the core network, Bluetooth and printing services."));
        add_info_row(services,_("NetworkManager Service"),localized_service_status(member(sys,"networkmanager_service","unknown")));
        add_info_row(services,_("Bluetooth Service"),localized_service_status(member(sys,"bluetooth_service","unknown")));
        add_info_row(services,_("Printing Service"),localized_service_status(member(sys,"cups_service","unknown")));
        gtk_box_append(GTK_BOX(box),services);
        GtkWidget* kernel_diagnostics=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(kernel_diagnostics),_("Kernel Diagnostics"));
        add_info_row(kernel_diagnostics,_("Loaded Kernel Modules"),localized_diagnostic_value(member(sys,"loaded_modules",_("Unknown"))));
        add_info_row(kernel_diagnostics,_("Recent Kernel Warnings"),localized_diagnostic_value(member(sys,"kernel_log_summary",_("Unknown"))));
        gtk_box_append(GTK_BOX(box),kernel_diagnostics);
        JsonArray* devices=json_object_get_array_member(root,"devices");
        if(devices&&json_array_get_length(devices)>0){
            GtkWidget* inventory=adw_preferences_group_new();
            adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(inventory),_("Complete Hardware Inventory"));
            adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(inventory),_("All detected hardware from PCI, USB, CPU, DMI, DRM, network, storage, input, audio, firmware and other kernel device interfaces."));
            for(guint i=0;i<json_array_get_length(devices);++i){
                JsonObject* device=json_array_get_object_element(devices,i);
                const std::string driver=member(device,"driver",_("None"));
                const std::string raw_category=member(device,"category",_("Unknown"));
                std::string subtitle=std::string(_(raw_category.c_str()))+" • "+member(device,"bus","");
                const std::string vendor_id=member(device,"vendor_id","");
                const std::string device_id=member(device,"device_id","");
                if(!vendor_id.empty()&&!device_id.empty())subtitle+=" "+vendor_id+":"+device_id;
                subtitle+=" • "+std::string(_("Driver: "))+driver;
                if(driver=="None"&&json_object_has_member(device,"candidate_modules")){
                    JsonArray* candidates=json_object_get_array_member(device,"candidate_modules");
                    if(candidates&&json_array_get_length(candidates)>0){
                        subtitle+=std::string(" • ")+_("Kernel driver candidates: ");
                        const guint shown=std::min(json_array_get_length(candidates),3u);
                        for(guint j=0;j<shown;++j){if(j)subtitle+=", ";subtitle+=json_array_get_string_element(candidates,j);}
                        if(json_array_get_length(candidates)>shown)subtitle+="…";
                    }
                }
                if(member(device,"module_loaded","false")=="true")subtitle+=std::string(" • ")+_("Kernel module loaded");
                add_status_row(inventory,member(device,"name"),subtitle,member(device,"driver_bound","false")=="true");
            }
            gtk_box_append(GTK_BOX(box),inventory);
        }
    }
    gtk_stack_add_named(state.stack,scroll,"System Info");
}
void refresh_backups();
std::string human_size(const std::string& raw){
    try{
        double value=std::stod(raw);
        const char* units[]={"B","KB","MB","GB","TB"};
        guint index=0;
        while(value>=1024.0&&index<4){value/=1024.0;++index;}
        std::ostringstream out;out<<std::fixed<<std::setprecision(index?1:0)<<value<<" "<<units[index];return out.str();
    }catch(...){return raw+" B";}
}
void backup_page(){
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    GtkWidget* operations=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(operations),_("Backup Operations"));
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(operations),_("Create, restore or remove a verified driver package and module-configuration snapshot."));
    GtkWidget* actions=gtk_flow_box_new();
    gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(actions),GTK_SELECTION_NONE);
    gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(actions),1);
    gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(actions),3);
    gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(actions),8);
    gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(actions),8);
    gtk_flow_box_set_homogeneous(GTK_FLOW_BOX(actions),TRUE);
    GtkWidget* create=gtk_button_new_with_label(_("Create Backup"));
    gtk_widget_add_css_class(create,"suggested-action");
    g_signal_connect(create,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){run_async([](){return pdm_backup_create_json();},_("Backup created: "),false);}),nullptr);
    gtk_flow_box_insert(GTK_FLOW_BOX(actions),create,-1);
    GtkWidget* restore=gtk_button_new_with_label(_("Restore Selected"));
    g_signal_connect(restore,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){if(state.selected_backup.empty()){toast(_("Select a backup first"));return;}confirm_backup("restore",state.selected_backup);}),nullptr);
    gtk_flow_box_insert(GTK_FLOW_BOX(actions),restore,-1);
    GtkWidget* del=gtk_button_new_with_label(_("Delete Selected"));
    gtk_widget_add_css_class(del,"destructive-action");
    g_signal_connect(del,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){if(state.selected_backup.empty()){toast(_("Select a backup first"));return;}confirm_backup("delete",state.selected_backup);}),nullptr);
    gtk_flow_box_insert(GTK_FLOW_BOX(actions),del,-1);
    gtk_box_append(GTK_BOX(box),operations);
    gtk_box_append(GTK_BOX(box),actions);
    GtkWidget* group=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),_("Existing Backups"));
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(group),_("Select a snapshot to restore or delete it."));
    state.backup_list=GTK_LIST_BOX(gtk_list_box_new());
    gtk_list_box_set_selection_mode(state.backup_list,GTK_SELECTION_SINGLE);
    gtk_widget_add_css_class(GTK_WIDGET(state.backup_list),"boxed-list");
    g_signal_connect(state.backup_list,"row-selected",G_CALLBACK(+[](GtkListBox*,GtkListBoxRow* row,gpointer){state.selected_backup.clear();if(row){GtkWidget* child=gtk_list_box_row_get_child(row);const char* path=static_cast<const char*>(g_object_get_data(G_OBJECT(child),"backup-path"));if(path)state.selected_backup=path;}}),nullptr);
    gtk_box_append(GTK_BOX(box),group);
    gtk_box_append(GTK_BOX(box),GTK_WIDGET(state.backup_list));
    gtk_stack_add_named(state.stack,scroll,"Backup");
    refresh_backups();
}
void refresh_backups(){
    state.selected_backup.clear();
    if(!state.backup_list)return;
    GtkWidget* child=gtk_widget_get_first_child(GTK_WIDGET(state.backup_list));
    while(child){GtkWidget* next=gtk_widget_get_next_sibling(child);gtk_list_box_remove(state.backup_list,child);child=next;}
    JsonNode* n=parse_json(pdm_backup_list_json());
    if(n&&JSON_NODE_HOLDS_ARRAY(n)){
        JsonArray* a=json_node_get_array(n);
        for(guint i=0;i<json_array_get_length(a);++i){
            JsonObject* o=json_array_get_object_element(a,i);
            GtkWidget* row=adw_action_row_new();
            const std::string name=member(o,"name"),path=member(o,"path");
            adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),name.c_str());
            const std::string subtitle=member(o,"driver_count","0")+" "+_("drivers")+" • "+member(o,"date")+" • "+human_size(member(o,"size_bytes","0"));
            adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
            g_object_set_data_full(G_OBJECT(row),"backup-path",g_strdup(path.c_str()),g_free);
            gtk_list_box_append(state.backup_list,row);
        }
        json_node_unref(n);
    }
    if(gtk_widget_get_first_child(GTK_WIDGET(state.backup_list))==nullptr){
        GtkWidget* row=adw_action_row_new();
        adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),_("No backups found"));
        adw_action_row_set_subtitle(ADW_ACTION_ROW(row),_("Create a backup to preserve the installed driver package list."));
        gtk_list_box_append(state.backup_list,row);
    }
}
void logs_page(){GtkWidget* scroll=page_shell();GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));GtkWidget* header=gtk_box_new(GTK_ORIENTATION_HORIZONTAL,8);GtkWidget* label=gtk_label_new(_("Operation Log"));gtk_widget_add_css_class(label,"title-3");gtk_widget_set_hexpand(label,TRUE);gtk_label_set_xalign(GTK_LABEL(label),0);gtk_box_append(GTK_BOX(header),label);GtkWidget* clear=gtk_button_new_with_label(_("Clear Logs"));g_signal_connect(clear,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){state.logs.clear();gtk_text_buffer_set_text(state.log_buffer,"",0);}),nullptr);gtk_box_append(GTK_BOX(header),clear);gtk_box_append(GTK_BOX(box),header);GtkWidget* frame=gtk_scrolled_window_new();gtk_scrolled_window_set_min_content_height(GTK_SCROLLED_WINDOW(frame),360);gtk_widget_add_css_class(frame,"card");GtkWidget* view=gtk_text_view_new();gtk_text_view_set_editable(GTK_TEXT_VIEW(view),FALSE);gtk_text_view_set_monospace(GTK_TEXT_VIEW(view),TRUE);gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(view),GTK_WRAP_WORD_CHAR);gtk_text_view_set_top_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_bottom_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_left_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_right_margin(GTK_TEXT_VIEW(view),12);state.log_buffer=gtk_text_view_get_buffer(GTK_TEXT_VIEW(view));gtk_text_buffer_set_text(state.log_buffer,state.logs.c_str(),-1);gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(frame),view);gtk_box_append(GTK_BOX(box),frame);gtk_stack_add_named(state.stack,scroll,"Logs");}
void update_sidebar();
void select_page(GtkListBoxRow* row);
void render_all(char* profiles_raw,char* snapshot_raw){
    const char* visible=gtk_stack_get_visible_child_name(state.stack);
    std::string selected=visible?visible:_("GPU");
    while(GtkWidget* child=gtk_widget_get_first_child(GTK_WIDGET(state.stack)))gtk_stack_remove(state.stack,child);
    state.backup_list=nullptr;
    state.profiles=load_profiles(profiles_raw);
    JsonNode* snapshot=parse_json(snapshot_raw);
    JsonObject* root=snapshot&&JSON_NODE_HOLDS_OBJECT(snapshot)?json_node_get_object(snapshot):nullptr;
    if(root){
        JsonObject* gpu=json_object_get_object_member(root,"gpu");
        JsonObject* sys=json_object_get_object_member(root,"system");
        state.sidebar_subtitles[0]=member(gpu,"vendor","Graphics");
        const std::string model=member(gpu,"model","");
        if(!model.empty())state.sidebar_subtitles[0]+=" ("+model+")";
        JsonArray* devices=json_object_get_array_member(root,"devices");
        guint networks=0;
        bool bluetooth_active=false;
        if(devices)for(guint i=0;i<json_array_get_length(devices);++i){
            JsonObject* d=json_array_get_object_element(devices,i);
            const std::string cat=member(d,"category","");
            if(cat=="Network")++networks;
            if(cat=="Bluetooth"&&(member(d,"service_active","")=="true"||member(d,"driver","")!=""))bluetooth_active=true;
        }
        const bool cpu_microcode=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& p){return p.category=="CPU"&&p.fully_installed;});
        state.sidebar_subtitles[1]=cpu_microcode?_("Microcode installed"):_("Microcode status");
        const bool firmware_installed=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& p){return p.category=="Firmware"&&p.fully_installed;});
        state.sidebar_subtitles[2]=firmware_installed?_("Firmware package installed"):_("Firmware package status");
        state.sidebar_subtitles[3]=std::to_string(networks)+" "+_("device(s)");
        const bool audio_installed=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& p){return p.category=="Audio"&&p.fully_installed;});
        state.sidebar_subtitles[4]=audio_installed?_("Installed"):_("Not installed");
        if(!bluetooth_active)bluetooth_active=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& p){return p.category=="Bluetooth"&&p.fully_installed;});
        state.sidebar_subtitles[5]=bluetooth_active?_("Active"):_("Disabled");
        const bool printer_installed=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& p){return p.category=="Printer"&&p.fully_installed;});
        const bool scanner_installed=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& p){return p.category=="Scanner"&&p.fully_installed;});
        state.sidebar_subtitles[6]=printer_installed?_("Print stack installed"):_("Print support");
        state.sidebar_subtitles[7]=scanner_installed?_("Scanner stack installed"):_("Scanner support");
        state.sidebar_subtitles[8]=member(sys,"os","Parch GNU/Linux");
        state.sidebar_subtitles[9]=_("Driver backups");
        state.sidebar_subtitles[10]=_("Operation logs");
    }
    profile_page("GPU",_("GPU"),_("Graphics adapters detected by system prober"),root);
    profile_page("CPU",_("CPU"),_("Processors and CPU microcode status"),root);
    profile_page("Firmware",_("Firmware"),_("System firmware and firmware package status"),root);
    profile_page("Network",_("Network"),_("Network interfaces detected by system prober"),root);
    profile_page("Audio",_("Audio"),_("Audio cards and controllers detected"),root);
    profile_page("Bluetooth",_("Bluetooth"),_("Bluetooth controllers and USB adapters"),root);
    profile_page("Printer",_("Printer"),_("Printing drivers and services"),root);
    profile_page("Scanner",_("Scanner"),_("Scanner backends and device support"),root);
    info_page(root);
    if(snapshot)json_node_unref(snapshot);
    backup_page();
    logs_page();
    update_sidebar();
    const std::array<const char*,11> page_names{{_("GPU"),_("CPU"),_("Firmware"),_("Network"),_("Audio"),_("Bluetooth"),_("Printer"),_("Scanner"),_("System Info"),_("Backup"),_("Logs")}};
    guint selected_index=0;
    for(guint i=0;i<page_names.size();++i){if(selected==page_names[i]){selected_index=i;break;}}
    if(state.sidebar)gtk_list_box_select_row(state.sidebar,gtk_list_box_get_row_at_index(state.sidebar,static_cast<int>(selected_index)));
    if(gtk_stack_get_child_by_name(state.stack,selected.c_str()))gtk_stack_set_visible_child_name(state.stack,selected.c_str());
}
void refresh_all(){
    if(state.shutting_down)return;
    if(state.refreshing){state.refresh_pending=true;return;}
    state.refreshing=true;
    std::thread([](){
        char* profiles=pdm_profiles_json("ALL");
        char* snapshot=pdm_snapshot_json();
        struct RefreshResult{char* profiles;char* snapshot;};
        auto* result=new RefreshResult{profiles,snapshot};
        g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer data)->gboolean{
            auto* result=static_cast<RefreshResult*>(data);
            state.refreshing=false;
            if(state.shutting_down){
                pdm_free_string(result->profiles);
                pdm_free_string(result->snapshot);
                state.refresh_pending=false;
                delete result;
                return G_SOURCE_REMOVE;
            }
            render_all(result->profiles,result->snapshot);
            delete result;
            if(state.refresh_pending){state.refresh_pending=false;refresh_all();}
            return G_SOURCE_REMOVE;
        },result,nullptr);
    }).detach();
}
void select_page(GtkListBoxRow* row){if(!row||!ADW_IS_PREFERENCES_ROW(row))return;const char* name=adw_preferences_row_get_title(ADW_PREFERENCES_ROW(row));if(!name||!gtk_stack_get_child_by_name(state.stack,name))return;gtk_stack_set_visible_child_name(state.stack,name);const char* subtitle=_("Parch Driver Manager");if(g_str_equal(name,_("GPU")))subtitle=_("Graphics Drivers");else if(g_str_equal(name,_("CPU")))subtitle=_("CPU Microcode");else if(g_str_equal(name,_("Firmware")))subtitle=_("Device Firmware");else if(g_str_equal(name,_("Network")))subtitle=_("Network Interfaces");else if(g_str_equal(name,_("Audio")))subtitle=_("Audio Stack");else if(g_str_equal(name,_("Bluetooth")))subtitle=_("Bluetooth Services");else if(g_str_equal(name,_("Printer")))subtitle=_("Printing Drivers");else if(g_str_equal(name,_("Scanner")))subtitle=_("Scanner Backends");else if(g_str_equal(name,_("System Info")))subtitle=_("Hardware and OS Details");else if(g_str_equal(name,_("Backup")))subtitle=_("Manage driver backups");else if(g_str_equal(name,_("Logs")))subtitle=_("Activity and Event Logs");adw_window_title_set_title(state.content_title,name);adw_window_title_set_subtitle(state.content_title,subtitle);if(adw_overlay_split_view_get_collapsed(state.split))adw_overlay_split_view_set_show_sidebar(state.split,FALSE);}
void build_sidebar(){
    state.sidebar=GTK_LIST_BOX(gtk_list_box_new());
    gtk_list_box_set_selection_mode(state.sidebar,GTK_SELECTION_SINGLE);
    gtk_widget_add_css_class(GTK_WIDGET(state.sidebar),"navigation-sidebar");
    gtk_widget_add_css_class(GTK_WIDGET(state.sidebar),"boxed-list");
    gtk_widget_set_vexpand(GTK_WIDGET(state.sidebar),TRUE);
    const std::array<std::array<const char*,3>,11> pages{{{{_("GPU"),"video-display-symbolic",_("Graphics Drivers")}},{{_("CPU"),"computer-symbolic",_("CPU Microcode")}},{{_("Firmware"),"applications-system-symbolic",_("Device Firmware")}},{{_("Network"),"network-wireless-symbolic",_("Network Interfaces")}},{{_("Audio"),"audio-card-symbolic",_("Audio Stack")}},{{_("Bluetooth"),"bluetooth-symbolic",_("Bluetooth Services")}},{{_("Printer"),"printer-symbolic",_("Printing Drivers")}},{{_("Scanner"),"scanner-symbolic",_("Scanner Backends")}},{{_("System Info"),"preferences-system-symbolic",_("Hardware and OS Details")}},{{_("Backup"),"drive-harddisk-symbolic",_("Manage driver backups")}},{{_("Logs"),"text-x-generic-symbolic",_("Activity and Event Logs")}}}};
    state.sidebar_rows.clear();
    for(guint i=0;i<pages.size();++i){
        const auto& item=pages[i];
        GtkWidget* row=adw_action_row_new();
        adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),item[0]);
        adw_action_row_set_subtitle(ADW_ACTION_ROW(row),item[2]);
        GtkWidget* icon=gtk_image_new_from_icon_name(item[1]);
        adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);
        state.sidebar_rows.push_back(ADW_ACTION_ROW(row));
        gtk_list_box_append(state.sidebar,row);
    }
    g_signal_connect(state.sidebar,"row-selected",G_CALLBACK(+[](GtkListBox*,GtkListBoxRow* row,gpointer){select_page(row);}),nullptr);
}
void update_sidebar(){
    for(guint i=0;i<state.sidebar_rows.size()&&i<state.sidebar_subtitles.size();++i){
        if(!state.sidebar_subtitles[i].empty())adw_action_row_set_subtitle(state.sidebar_rows[i],state.sidebar_subtitles[i].c_str());
    }
}
GtkWidget* settings_menu(){GtkWidget* pop=gtk_popover_new();GtkWidget* box=gtk_box_new(GTK_ORIENTATION_VERTICAL,6);gtk_widget_set_margin_top(box,10);gtk_widget_set_margin_bottom(box,10);gtk_widget_set_margin_start(box,10);gtk_widget_set_margin_end(box,10);
    GtkWidget* theme_label=gtk_label_new(_("Appearance"));gtk_label_set_xalign(GTK_LABEL(theme_label),0);gtk_box_append(GTK_BOX(box),theme_label);
    const std::array<std::pair<const char*,const char*>,3> themes{{{_("System"),"auto"},{_("Light"),"light"},{_("Dark"),"dark"}}};
    for(auto [label,value]:themes){GtkWidget* b=gtk_button_new_with_label(label);gtk_widget_add_css_class(b,"flat");g_signal_connect(b,"clicked",G_CALLBACK(+[](GtkButton* b,gpointer data){save_pref("theme",static_cast<const char*>(data));apply_theme();gtk_popover_popdown(GTK_POPOVER(gtk_widget_get_ancestor(GTK_WIDGET(b),GTK_TYPE_POPOVER)));}),const_cast<char*>(value));gtk_box_append(GTK_BOX(box),b);}
    GtkWidget* divider=gtk_separator_new(GTK_ORIENTATION_HORIZONTAL);gtk_box_append(GTK_BOX(box),divider);GtkWidget* db=gtk_button_new_with_label(_("Update hardware databases"));gtk_widget_add_css_class(db,"flat");g_signal_connect(db,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){refresh_hardware_databases(true);}),nullptr);gtk_box_append(GTK_BOX(box),db);GtkWidget* lang=gtk_label_new(_("Language (restart required)"));gtk_label_set_xalign(GTK_LABEL(lang),0);gtk_box_append(GTK_BOX(box),lang);
    const std::array<std::pair<const char*,const char*>,2> languages{{{"English","en"},{"فارسی","fa"}}};for(auto [label,value]:languages){GtkWidget* b=gtk_button_new_with_label(label);gtk_widget_add_css_class(b,"flat");g_signal_connect(b,"clicked",G_CALLBACK(+[](GtkButton* b,gpointer data){save_pref("language",static_cast<const char*>(data));gtk_popover_popdown(GTK_POPOVER(gtk_widget_get_ancestor(GTK_WIDGET(b),GTK_TYPE_POPOVER)));toast(_("Restart the application to apply the language change."));}),const_cast<char*>(value));gtk_box_append(GTK_BOX(box),b);}
    gtk_box_append(GTK_BOX(box),gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));GtkWidget* shortcuts=gtk_button_new_with_label(_("Keyboard Shortcuts"));gtk_widget_add_css_class(shortcuts,"flat");g_signal_connect(shortcuts,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){GtkWidget* d=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_INFO,GTK_BUTTONS_CLOSE,"%s",_("Keyboard Shortcuts"));gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(d),"%s",_("Ctrl + R  Refresh hardware\nCtrl + Q  Quit application"));g_signal_connect(d,"response",G_CALLBACK(+[](GtkDialog* dialog,int,gpointer){gtk_window_destroy(GTK_WINDOW(dialog));}),nullptr);gtk_window_present(GTK_WINDOW(d));}),nullptr);gtk_box_append(GTK_BOX(box),shortcuts);GtkWidget* about=gtk_button_new_with_label(_("About Parch Driver Manager"));gtk_widget_add_css_class(about,"flat");g_signal_connect(about,"clicked",G_CALLBACK(+[](GtkButton* b,gpointer){AdwAboutWindow* w=ADW_ABOUT_WINDOW(adw_about_window_new());adw_about_window_set_application_name(w,_("Parch Driver Manager"));adw_about_window_set_application_icon(w,APP_ID);adw_about_window_set_version(w,"2.0.0");adw_about_window_set_developer_name(w,"Parch GNU/Linux");adw_about_window_set_website(w,"https://github.com/Arvinkheradmand/Parch-Driver-Manager");adw_about_window_set_issue_url(w,"https://github.com/Arvinkheradmand/Parch-Driver-Manager/issues");adw_about_window_set_license_type(w,GTK_LICENSE_GPL_3_0);gtk_window_set_transient_for(GTK_WINDOW(w),GTK_WINDOW(state.window));gtk_window_present(GTK_WINDOW(w));}),nullptr);gtk_box_append(GTK_BOX(box),about);GtkWidget* quit=gtk_button_new_with_label(_("Quit"));gtk_widget_add_css_class(quit,"flat");g_signal_connect(quit,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){if(state.busy||state.authorizing||state.planning){toast(_("A privileged operation or authorization check is still running. Wait for it to finish before closing."));return;}if(state.window)gtk_window_close(GTK_WINDOW(state.window));else g_application_quit(G_APPLICATION(state.app));}),nullptr);gtk_box_append(GTK_BOX(box),quit);
    gtk_popover_set_child(GTK_POPOVER(pop),box);return pop;
}
void apply_css();
void activate(GApplication* app,gpointer){if(state.window){gtk_window_present(GTK_WINDOW(state.window));return;}state.window=ADW_APPLICATION_WINDOW(adw_application_window_new(GTK_APPLICATION(app)));apply_theme();apply_css();gtk_window_set_title(GTK_WINDOW(state.window),_("Parch Driver Manager"));const int saved_w=std::max(360,g_key_file_get_integer(preferences,"Window","width",nullptr));const int saved_h=std::max(500,g_key_file_get_integer(preferences,"Window","height",nullptr));gtk_window_set_default_size(GTK_WINDOW(state.window),saved_w>360?saved_w:950,saved_h>500?saved_h:680);if(g_key_file_get_boolean(preferences,"Window","maximized",nullptr))gtk_window_maximize(GTK_WINDOW(state.window));GSimpleAction* refresh_action=g_simple_action_new("refresh",nullptr);g_signal_connect(refresh_action,"activate",G_CALLBACK(+[](GSimpleAction*,GVariant*){refresh_all();toast(_("Hardware information refreshed"));}),nullptr);g_action_map_add_action(G_ACTION_MAP(state.window),G_ACTION(refresh_action));g_object_unref(refresh_action);static const char* refresh_accels[]={"<primary>r",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(state.app),"win.refresh",refresh_accels);
    g_signal_connect(state.window,"close-request",G_CALLBACK(+[](GtkWindow* w,gpointer)->gboolean{if(state.busy||state.authorizing||state.planning){toast(_("A privileged operation or authorization check is still running. Wait for it to finish before closing."));return TRUE;}state.shutting_down=true;g_key_file_set_boolean(preferences,"Window","maximized",gtk_window_is_maximized(w));if(!gtk_window_is_maximized(w)){g_key_file_set_integer(preferences,"Window","width",gtk_widget_get_width(GTK_WIDGET(w)));g_key_file_set_integer(preferences,"Window","height",gtk_widget_get_height(GTK_WIDGET(w)));}gsize n=0;gchar* data=g_key_file_to_data(preferences,&n,nullptr);gchar* dir=g_path_get_dirname(preference_path.c_str());g_mkdir_with_parents(dir,0700);g_file_set_contents(preference_path.c_str(),data,static_cast<gssize>(n),nullptr);g_free(dir);g_free(data);if(state.authorization_timeout){g_source_remove(state.authorization_timeout);state.authorization_timeout=0;}state.authorization_button=nullptr;return FALSE;}),nullptr);
    AdwToastOverlay* overlay=ADW_TOAST_OVERLAY(adw_toast_overlay_new());adw_application_window_set_content(state.window,GTK_WIDGET(overlay));state.split=ADW_OVERLAY_SPLIT_VIEW(adw_overlay_split_view_new());adw_overlay_split_view_set_min_sidebar_width(state.split,240);adw_overlay_split_view_set_max_sidebar_width(state.split,300);adw_overlay_split_view_set_show_sidebar(state.split,TRUE);adw_toast_overlay_set_child(overlay,GTK_WIDGET(state.split));
    GtkWidget* sidebar=gtk_box_new(GTK_ORIENTATION_VERTICAL,8);gtk_widget_set_margin_top(sidebar,8);gtk_widget_set_margin_bottom(sidebar,8);gtk_widget_set_margin_start(sidebar,8);gtk_widget_set_margin_end(sidebar,8);GtkWidget* side_header=adw_header_bar_new();GtkWidget* side_title=adw_window_title_new(_("Parch Drivers"),_("Categories"));adw_header_bar_set_title_widget(ADW_HEADER_BAR(side_header),side_title);GtkWidget* side_refresh=gtk_button_new_from_icon_name("view-refresh-symbolic");gtk_widget_add_css_class(side_refresh,"flat");gtk_widget_set_tooltip_text(side_refresh,_("Refresh hardware detection"));g_signal_connect(side_refresh,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){refresh_all();toast(_("Hardware information refreshed"));}),nullptr);adw_header_bar_pack_start(ADW_HEADER_BAR(side_header),side_refresh);gtk_box_append(GTK_BOX(sidebar),side_header);GtkWidget* side_scroll=gtk_scrolled_window_new();gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(side_scroll),GTK_POLICY_NEVER,GTK_POLICY_AUTOMATIC);gtk_widget_set_vexpand(side_scroll,TRUE);build_sidebar();gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(side_scroll),GTK_WIDGET(state.sidebar));gtk_box_append(GTK_BOX(sidebar),side_scroll);adw_overlay_split_view_set_sidebar(state.split,sidebar);
    GtkWidget* content=gtk_box_new(GTK_ORIENTATION_VERTICAL,0);GtkWidget* header=adw_header_bar_new();GtkWidget* title=adw_window_title_new(_("Select a Category"),_("Parch Driver Manager"));state.content_title=ADW_WINDOW_TITLE(title);adw_header_bar_set_title_widget(ADW_HEADER_BAR(header),title);GtkWidget* toggle=gtk_button_new_from_icon_name("sidebar-show-symbolic");gtk_widget_add_css_class(toggle,"flat");g_signal_connect(toggle,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){adw_overlay_split_view_set_show_sidebar(state.split,!adw_overlay_split_view_get_show_sidebar(state.split));}),nullptr);adw_header_bar_pack_start(ADW_HEADER_BAR(header),toggle);state.authorization_button=gtk_button_new_from_icon_name("changes-prevent-symbolic");gtk_widget_add_css_class(state.authorization_button,"flat");gtk_widget_set_tooltip_text(state.authorization_button,_("Authorize administrative operations for a short time"));g_signal_connect(state.authorization_button,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){authorize_admin_session();}),nullptr);adw_header_bar_pack_end(ADW_HEADER_BAR(header),state.authorization_button);GtkWidget* menu=gtk_menu_button_new();gtk_menu_button_set_icon_name(GTK_MENU_BUTTON(menu),"open-menu-symbolic");gtk_menu_button_set_popover(GTK_MENU_BUTTON(menu),settings_menu());adw_header_bar_pack_end(ADW_HEADER_BAR(header),menu);gtk_box_append(GTK_BOX(content),header);state.progress=GTK_PROGRESS_BAR(gtk_progress_bar_new());gtk_widget_set_visible(GTK_WIDGET(state.progress),FALSE);gtk_box_append(GTK_BOX(content),GTK_WIDGET(state.progress));state.stack=GTK_STACK(gtk_stack_new());gtk_stack_set_transition_type(state.stack,GTK_STACK_TRANSITION_TYPE_CROSSFADE);gtk_stack_set_transition_duration(state.stack,200);gtk_widget_set_vexpand(GTK_WIDGET(state.stack),TRUE);gtk_box_append(GTK_BOX(content),GTK_WIDGET(state.stack));adw_overlay_split_view_set_content(state.split,content);refresh_all();gtk_list_box_select_row(state.sidebar,gtk_list_box_get_row_at_index(state.sidebar,0));gtk_window_present(GTK_WINDOW(state.window));refresh_hardware_databases(false);g_timeout_add_seconds(86400,+[](gpointer)->gboolean{refresh_hardware_databases(false);return G_SOURCE_CONTINUE;},nullptr);
}
void apply_css(){GtkCssProvider* css=gtk_css_provider_new();gtk_css_provider_load_from_data(css,".navigation-sidebar row { min-height:48px; padding:6px 12px; border-radius:8px; margin:2px 6px; } .navigation-sidebar row label.title { font-weight:600; font-size:0.95em; } .navigation-sidebar row label.subtitle { font-size:0.8em; opacity:0.7; } .navigation-sidebar row image { margin-right:8px; opacity:0.85; } .success-icon { color:@success_color; } .warning-icon { color:@warning_color; } .error-icon { color:@error_color; } .card { background:@card_bg_color; border-radius:12px; padding:4px; border:1px solid @card_shade_color; } .status-badge { padding:2px 8px; border-radius:12px; font-size:0.8em; font-weight:600; } .pill { border-radius:9999px; padding:4px 16px; font-weight:600; }",-1);gtk_style_context_add_provider_for_display(gdk_display_get_default(),GTK_STYLE_PROVIDER(css),GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);g_object_unref(css);}
}
int main(int argc,char** argv){preferences=g_key_file_new();gchar* config=g_build_filename(g_get_user_config_dir(),"parch-driver-manager","settings.ini",nullptr);preference_path=config;g_free(config);g_key_file_load_from_file(preferences,preference_path.c_str(),G_KEY_FILE_KEEP_COMMENTS,nullptr);const auto language=pref("language","en");if(language=="fa"){g_setenv("LANGUAGE","fa",TRUE);gtk_widget_set_default_direction(GTK_TEXT_DIR_RTL);}else{g_setenv("LANGUAGE","en",TRUE);gtk_widget_set_default_direction(GTK_TEXT_DIR_LTR);}setlocale(LC_ALL,"");const char* locale_dir="/usr/share/locale";if(g_getenv("FLATPAK_ID"))locale_dir="/app/share/locale";else if(g_getenv("APPDIR")){static std::string path=std::string(g_getenv("APPDIR"))+"/usr/share/locale";locale_dir=path.c_str();}bindtextdomain("parch-driver-manager",locale_dir);bind_textdomain_codeset("parch-driver-manager","UTF-8");textdomain("parch-driver-manager");AdwApplication* app=ADW_APPLICATION(adw_application_new(APP_ID,G_APPLICATION_DEFAULT_FLAGS));state.app=GTK_APPLICATION(app);GSimpleAction* quit_action=g_simple_action_new("quit",nullptr);g_signal_connect(quit_action,"activate",G_CALLBACK(+[](GSimpleAction*,GVariant*){if(state.busy||state.refreshing||state.database_busy||state.authorizing||state.planning){toast(_("An operation or system refresh is still running. Wait for it to finish before closing."));return;}g_application_quit(G_APPLICATION(state.app));}),nullptr);g_action_map_add_action(G_ACTION_MAP(app),G_ACTION(quit_action));g_object_unref(quit_action);static const char* quit_accels[]={"<primary>q",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(app),"app.quit",quit_accels);g_signal_connect(app,"activate",G_CALLBACK(activate),nullptr);int status=g_application_run(G_APPLICATION(app),argc,argv);g_object_unref(app);g_key_file_unref(preferences);return status;}
