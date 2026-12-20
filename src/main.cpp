#include "backend.h"
#include <adwaita.h>
#include <json-glib/json-glib.h>
#include <gtk/gtk.h>
#include <glib/gi18n.h>
#include <libintl.h>
#include <algorithm>
#include <atomic>
#include <clocale>
#include <array>
#include <string>
#include <vector>
#include <thread>
#include <functional>
#include <utility>
#include <iomanip>
#include <sstream>

namespace {
constexpr const char* APP_ID = "com.parchlinux.DriverManager";
struct Profile { guint id{}; std::string category, name, description, module, packages, owned_packages, missing_packages, header_packages; bool installed{}, complete{}, managed{}, module_disabled{}, update_available{}, dkms_ready{true}, headers_identified{true}; };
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
    std::array<std::string,8> sidebar_subtitles;
    bool busy{};
    guint pulse_id{};
    std::string logs;
    std::string log_filter;
    std::thread worker;
    std::atomic<bool> shutting_down{false};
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
std::string log_file_path(){
    const char* custom=g_getenv("PARCH_DM_CACHE_DIR");
    gchar* directory=(custom&&*custom)?g_strdup(custom):g_build_filename(g_get_user_cache_dir(),"parch-driver-manager",nullptr);
    g_mkdir_with_parents(directory,0700);
    gchar* path=g_build_filename(directory,"parch-dm.log",nullptr);
    std::string result=path?path:"";
    g_free(path);g_free(directory);return result;
}
void save_logs(){
    const std::string path=log_file_path();
    if(!path.empty())g_file_set_contents(path.c_str(),state.logs.data(),static_cast<gssize>(state.logs.size()),nullptr);
}
void load_logs(){
    const std::string path=log_file_path();gchar* contents=nullptr;gsize length=0;
    if(!path.empty()&&g_file_get_contents(path.c_str(),&contents,&length,nullptr)&&contents){state.logs.assign(contents,length);g_free(contents);}
}
void update_log_buffer(){
    if(!state.log_buffer)return;
    if(state.log_filter.empty()){
        gtk_text_buffer_set_text(state.log_buffer,state.logs.c_str(),static_cast<gint>(state.logs.size()));
        return;
    }
    gchar* query=g_utf8_casefold(state.log_filter.c_str(),-1);
    std::string filtered;
    std::istringstream lines(state.logs);
    std::string line;
    while(std::getline(lines,line)){
        gchar* folded=g_utf8_casefold(line.c_str(),-1);
        const bool matches=folded&&query&&g_strstr_len(folded,-1,query);
        g_free(folded);
        if(matches){filtered+=line;filtered+='\n';}
    }
    g_free(query);
    gtk_text_buffer_set_text(state.log_buffer,filtered.c_str(),static_cast<gint>(filtered.size()));
}
void log_line(const std::string& text) {
    GDateTime* now=g_date_time_new_now_local();gchar* stamp=now?g_date_time_format(now,"[%H:%M:%S] "):nullptr;if(now)g_date_time_unref(now);
    state.logs+=(stamp?stamp:"")+text+"\n";
    if(state.logs.size()>65536){auto pos=state.logs.find('\n',state.logs.size()-32768);if(pos!=std::string::npos)state.logs.erase(0,pos+1);}
    save_logs();
    g_free(stamp);
    update_log_buffer();
}
void toast(const std::string& text) {
    AdwToastOverlay* overlay=ADW_TOAST_OVERLAY(gtk_widget_get_parent(GTK_WIDGET(state.split)));
    if(overlay)adw_toast_overlay_add_toast(overlay,adw_toast_new(text.c_str()));
}
void set_busy(bool busy) { state.busy=busy;gtk_widget_set_sensitive(GTK_WIDGET(state.split),!busy);gtk_widget_set_visible(GTK_WIDGET(state.progress),busy);if(busy){gtk_progress_bar_pulse(state.progress);if(!state.pulse_id)state.pulse_id=g_timeout_add(100,+[](gpointer)->gboolean{if(!state.busy){state.pulse_id=0;return G_SOURCE_REMOVE;}gtk_progress_bar_pulse(state.progress);return G_SOURCE_CONTINUE;},nullptr);}else if(state.pulse_id){g_source_remove(state.pulse_id);state.pulse_id=0;} }
void show_result(char* raw,const std::string& success_prefix) {
    JsonNode* node=parse_json(raw); if(!node||!JSON_NODE_HOLDS_OBJECT(node)){toast(_("Unable to read operation result"));if(node)json_node_unref(node);set_busy(false);return;}
    JsonObject* o=json_node_get_object(node);bool ok=json_object_get_boolean_member(o,"ok");std::string message=member(o,"message",_("Unknown result"));message=gettext(message.c_str());
    log_line((ok?"✓ ":"✗ ")+message);toast((ok?success_prefix:std::string(_("Operation failed: ")))+message);json_node_unref(node);set_busy(false);
}
void refresh_all(bool notify=false);
void refresh_backups();
void run_async(std::function<char*()> work,const std::string& prefix,bool refresh){
    if(state.busy||state.shutting_down.load())return;
    if(state.worker.joinable())state.worker.join();
    set_busy(true);
    log_line(prefix+_("Operation started."));
    try{
    state.worker=std::thread([work=std::move(work),prefix,refresh](){
        char* raw=nullptr;
        try{raw=work();}catch(...){}
        struct Result{char* raw;std::string prefix;bool refresh;};
        auto* data=new Result{raw,prefix,refresh};
        if(state.shutting_down.load()){
            if(raw)pdm_free_string(raw);
            delete data;
            return;
        }
        g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer ptr)->gboolean{
            auto* result=static_cast<Result*>(ptr);
            if(state.shutting_down.load()){
                if(result->raw)pdm_free_string(result->raw);
                delete result;
                return G_SOURCE_REMOVE;
            }
            show_result(result->raw,result->prefix);
            if(result->refresh)refresh_all();else if(state.backup_list)refresh_backups();
            delete result;
            return G_SOURCE_REMOVE;
        },data,nullptr);
    });
    }catch(...){set_busy(false);toast(_("Unable to start background operation."));}
}
void run_profile(const char* action,guint id) {
    if(state.busy)return;log_line(std::string(_("Running "))+action+"...");std::string op=action;
    run_async([op,id](){return pdm_operation_json(op.c_str(),id);},op=="install"?_("Installed: "):_("Completed: "),true);
}
void confirm_action(GtkWindow* parent,const char* title,const char* body,const char* action,guint id) {
    GtkWidget* dialog=gtk_message_dialog_new(parent,GTK_DIALOG_MODAL,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",title);
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",body);gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Continue"),GTK_RESPONSE_ACCEPT,nullptr);
    struct Payload{std::string action;guint id;};auto* p=new Payload{action,id};
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* d,int response,gpointer data){auto* p=static_cast<Payload*>(data);if(response==GTK_RESPONSE_ACCEPT)run_profile(p->action.c_str(),p->id);delete p;gtk_window_destroy(GTK_WINDOW(d));}),p);gtk_window_present(GTK_WINDOW(dialog));
}
void confirm_backup(const char* action,const std::string& path){const bool restore=std::string(action)=="restore";GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",restore?_("Restore this backup?") :_("Delete this backup?"));gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",restore?_("Packages listed in this backup will be installed and managed driver configuration files will be restored.") :_("This backup folder will be permanently deleted."));gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,restore?_("Restore"):_("Delete"),GTK_RESPONSE_ACCEPT,nullptr);struct Payload{std::string action,path;};auto* p=new Payload{action,path};g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* d,int response,gpointer data){auto* p=static_cast<Payload*>(data);if(response==GTK_RESPONSE_ACCEPT){auto action=p->action;auto path=p->path;run_async([action,path](){return pdm_backup_action_json(action.c_str(),path.c_str());},action=="restore"?_("Restored: "):_("Deleted: "),false);}delete p;gtk_window_destroy(GTK_WINDOW(d));}),p);gtk_window_present(GTK_WINDOW(dialog));}
void confirm_gpu_repair(){
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",_("Repair graphics stack?"));
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("This checks the detected GPU drivers and refreshes the relevant kernel modules. NVIDIA-specific DKMS, Secure Boot and PRIME checks are applied only when an NVIDIA adapter is present. A reboot is never triggered automatically."));
    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Repair"),GTK_RESPONSE_ACCEPT,nullptr);
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* d,int response,gpointer){
        if(response==GTK_RESPONSE_ACCEPT)run_async([](){return pdm_gpu_repair_json();},_("Graphics repair: "),true);
        gtk_window_destroy(GTK_WINDOW(d));
    }),nullptr);
    gtk_window_present(GTK_WINDOW(dialog));
}
GtkWidget* page_shell() {
    GtkWidget* scroll=gtk_scrolled_window_new();gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(scroll),GTK_POLICY_NEVER,GTK_POLICY_AUTOMATIC);
    GtkWidget* clamp=adw_clamp_new();adw_clamp_set_maximum_size(ADW_CLAMP(clamp),840);gtk_widget_set_margin_top(clamp,16);gtk_widget_set_margin_bottom(clamp,16);gtk_widget_set_margin_start(clamp,12);gtk_widget_set_margin_end(clamp,12);gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll),clamp);
    GtkWidget* box=gtk_box_new(GTK_ORIENTATION_VERTICAL,18);gtk_widget_set_vexpand(box,FALSE);adw_clamp_set_child(ADW_CLAMP(clamp),box);g_object_set_data(G_OBJECT(scroll),"page-box",box);return scroll;
}
void add_status_row(GtkWidget* group,const std::string& title,const std::string& subtitle,bool ok=true) {
    GtkWidget* row=adw_action_row_new();adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),title.c_str());adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
    GtkWidget* icon=gtk_image_new_from_icon_name(ok?"emblem-ok-symbolic":"dialog-warning-symbolic");gtk_widget_add_css_class(icon,ok?"success-icon":"warning-icon");adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),row);
}
std::vector<Profile> parse_profiles(char* raw) {
    std::vector<Profile> out;
    JsonNode* root=parse_json(raw);
    if(!root||!JSON_NODE_HOLDS_ARRAY(root)){if(root)json_node_unref(root);return out;}
    JsonArray* arr=json_node_get_array(root);
    for(guint i=0;i<json_array_get_length(arr);++i){
        JsonObject* o=json_array_get_object_element(arr,i);
        Profile p;
        p.id=static_cast<guint>(json_object_get_int_member(o,"id"));
        p.category=member(o,"category");p.name=member(o,"name");p.description=member(o,"description");
        p.module=member(o,"module","");p.installed=json_object_get_boolean_member(o,"installed");p.complete=json_object_get_boolean_member(o,"complete");p.managed=json_object_get_boolean_member(o,"managed");
        p.module_disabled=json_object_get_boolean_member(o,"module_disabled");p.update_available=json_object_get_boolean_member(o,"update_available");
        if(json_object_has_member(o,"packages")){
            JsonArray* packages=json_object_get_array_member(o,"packages");
            for(guint j=0;j<json_array_get_length(packages);++j){if(j)p.packages+=" ";p.packages+=json_array_get_string_element(packages,j);}
        }
        if(json_object_has_member(o,"owned_packages")){
            JsonArray* packages=json_object_get_array_member(o,"owned_packages");
            for(guint j=0;j<json_array_get_length(packages);++j){if(j)p.owned_packages+=" ";p.owned_packages+=json_array_get_string_element(packages,j);}
        }
        if(json_object_has_member(o,"missing_packages")){
            JsonArray* packages=json_object_get_array_member(o,"missing_packages");
            for(guint j=0;j<json_array_get_length(packages);++j){if(j)p.missing_packages+=" ";p.missing_packages+=json_array_get_string_element(packages,j);}
        }
        if(json_object_has_member(o,"header_packages")){
            JsonArray* packages=json_object_get_array_member(o,"header_packages");
            for(guint j=0;j<json_array_get_length(packages);++j){if(j)p.header_packages+=" ";p.header_packages+=json_array_get_string_element(packages,j);}
        }
        p.dkms_ready=json_object_get_boolean_member(o,"dkms_ready");
        p.headers_identified=json_object_get_boolean_member(o,"headers_identified");
        out.push_back(std::move(p));
    }
    json_node_unref(root);
    return out;
}

std::string shared_packages_preview(const Profile& selected){
    std::istringstream selected_stream(selected.owned_packages);
    std::string package,shared;
    while(selected_stream>>package){
        bool used_elsewhere=false;
        for(const auto& other:state.profiles){
            if(other.id==selected.id||!other.installed)continue;
            std::istringstream other_stream(other.packages);
            std::string required;
            while(other_stream>>required){if(required==package){used_elsewhere=true;break;}}
            if(used_elsewhere)break;
        }
        if(used_elsewhere){if(!shared.empty())shared+=", ";shared+=package;}
    }
    return shared;
}
void profile_page(const char* category,const char* title,const char* description,JsonObject* root) {
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    auto has_installed_profile=[&](const char* wanted){return std::any_of(state.profiles.begin(),state.profiles.end(),[&](const Profile& p){return p.category==wanted&&p.installed;});};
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
            const bool matches_category=category==std::string("USB")
                ? member(d,"category","")=="USB"
                : member(d,"category","")==category||member(d,"function_category","")==category;
            if(!matches_category)continue;
            ++device_count;
            const std::string driver=member(d,"driver","");
            std::string subtitle=driver.empty()?std::string(_("No driver bound")):std::string(_("Driver in use: "))+driver;
            if(category==std::string("Bluetooth")){
                if(member(d,"service_active","")=="false")subtitle+=std::string(" • ")+_("No Bluetooth service running");
                if(member(d,"rfkill_status","")=="soft-blocked")subtitle+=std::string(" • ")+_("Bluetooth is soft-blocked");
                if(member(d,"rfkill_status","")=="hard-blocked")subtitle+=std::string(" • ")+_("Bluetooth is hard-blocked");
            }
            const bool active=!driver.empty()||(category==std::string("Network")&&network_stack)||(category==std::string("Bluetooth")&&(bluetooth_stack||member(d,"service_active","")=="true"));
            if(category==std::string("USB")){
                const std::string type=gettext(member(d,"device_type","USB Device").c_str());
                const std::string id=member(d,"usb_id","");
                const std::string location=member(d,"location","");
                subtitle=type+" • "+subtitle;
                if(!id.empty())subtitle+=" • "+id;
                if(!location.empty())subtitle+=" • "+location;
                GtkWidget* row=adw_action_row_new();
                adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),member(d,"name",_("Unknown USB device")));
                adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
                GtkWidget* icon=gtk_image_new_from_icon_name(member(d,"icon","drive-removable-media-symbolic").c_str());
                adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);
                adw_preferences_group_add(ADW_PREFERENCES_GROUP(hw),row);
            }else{
                add_status_row(hw,member(d,"name"),subtitle,active);
            }
        }
        if(device_count)gtk_box_append(GTK_BOX(box),hw);
        else{
            GtkWidget* status=adw_status_page_new();
            const char* status_title=category==std::string("GPU")?_("No GPU detected"):category==std::string("Network")?_("No Network devices detected"):category==std::string("Audio")?_("No Audio devices detected"):category==std::string("Bluetooth")?_("No Bluetooth devices detected"):_("No USB devices detected");
            const char* icon=category==std::string("GPU")?"computer-symbolic":category==std::string("Network")?"network-wireless-symbolic":category==std::string("Audio")?"audio-card-symbolic":category==std::string("Bluetooth")?"preferences-system-bluetooth-symbolic":"drive-removable-media-symbolic";
            adw_status_page_set_title(ADW_STATUS_PAGE(status),status_title);
            adw_status_page_set_icon_name(ADW_STATUS_PAGE(status),icon);
            gtk_box_append(GTK_BOX(box),status);
        }
    }
    if(std::string(category)=="USB"){
        GtkWidget* related=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(related),_("USB Adapter Driver Management"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(related),_("USB network, Bluetooth and audio adapters use the same driver profiles as their PCI counterparts. Most storage, keyboard, mouse and camera drivers are already supplied by the Linux kernel."));
        GtkWidget* actions=gtk_flow_box_new();
        gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(actions),GTK_SELECTION_NONE);
        gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(actions),1);
        gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(actions),3);
        gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(actions),6);
        gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(actions),6);
        const std::array<std::pair<const char*,guint>,3> destinations{{{_("Network drivers"),1},{_("Audio drivers"),2},{_("Bluetooth drivers"),3}}};
        for(const auto& destination:destinations){
            GtkWidget* button=gtk_button_new_with_label(destination.first);
            gtk_widget_add_css_class(button,"pill");
            g_signal_connect(button,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                const guint index=GPOINTER_TO_UINT(data);
                GtkListBoxRow* row=gtk_list_box_get_row_at_index(state.sidebar,index);
                if(row)gtk_list_box_select_row(state.sidebar,row);
            }),GUINT_TO_POINTER(destination.second));
            gtk_flow_box_insert(GTK_FLOW_BOX(actions),button,-1);
        }
        adw_preferences_group_add(ADW_PREFERENCES_GROUP(related),actions);
        gtk_box_append(GTK_BOX(box),related);
    }
    if(root&&(std::string(category)=="Network"||std::string(category)=="Audio"||std::string(category)=="Bluetooth")){
        JsonObject* services=json_object_get_object_member(root,"services");
        GtkWidget* status=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(status),_("Service and Radio Status"));
        if(std::string(category)=="Network"){
            add_status_row(status,_("NetworkManager"),member(services,"network_manager")=="true"?_("Active"):_("Inactive"),member(services,"network_manager")=="true");
            add_status_row(status,_("iwd"),member(services,"iwd")=="true"?_("Active"):_("Inactive"),member(services,"iwd")=="true");
            const std::string wifi=member(services,"wifi_rfkill",_("Not available"));
            add_status_row(status,_("Wi-Fi radio"),wifi=="hard-blocked"?_("Hardware blocked"):wifi=="soft-blocked"?_("Software blocked"):wifi=="unblocked"?_("Unblocked"):wifi,wifi=="unblocked"||wifi==_("Not available"));
        }else if(std::string(category)=="Audio"){
            add_status_row(status,_("PipeWire"),member(services,"pipewire")=="true"?_("Active"):_("Inactive"),member(services,"pipewire")=="true");
            add_status_row(status,_("PipeWire PulseAudio compatibility"),member(services,"pipewire_pulse")=="true"?_("Active"):_("Inactive"),member(services,"pipewire_pulse")=="true");
            add_status_row(status,_("WirePlumber"),member(services,"wireplumber")=="true"?_("Active"):_("Inactive"),member(services,"wireplumber")=="true");
            add_status_row(status,_("PulseAudio"),member(services,"pulseaudio")=="true"?_("Active"):_("Inactive"),member(services,"pulseaudio")=="true");
        }else{
            add_status_row(status,_("Bluetooth service"),member(services,"bluetooth")=="true"?_("Active"):_("Inactive"),member(services,"bluetooth")=="true");
        }
        gtk_box_append(GTK_BOX(box),status);
    }
    if(root&&std::string(category)=="GPU"){
        JsonObject* gpu=json_object_get_object_member(root,"gpu");
        const std::string vendor=member(gpu,"vendor","");
        if(vendor!="Unknown"&&!vendor.empty()){
            GtkWidget* repair_group=adw_preferences_group_new();
            adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(repair_group),_("Graphics Stack Maintenance"));
            adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(repair_group),_("Check and refresh the graphics driver stack for detected Intel, AMD and NVIDIA adapters. NVIDIA-specific checks are included when relevant."));
            GtkWidget* repair=gtk_button_new_with_label(_("Diagnose and repair graphics stack"));
            gtk_widget_add_css_class(repair,"suggested-action");
            gtk_widget_add_css_class(repair,"pill");
            g_signal_connect(repair,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){confirm_gpu_repair();}),nullptr);
            adw_preferences_group_add(ADW_PREFERENCES_GROUP(repair_group),repair);
            gtk_box_append(GTK_BOX(box),repair_group);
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
        adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),list);
        for(const auto& profile:state.profiles){
            if(profile.category!=category)continue;
            GtkWidget* row=adw_action_row_new();
            const char* profile_title=gettext(profile.name.c_str());
            const char* profile_description=gettext(profile.description.c_str());
            adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),profile_title);
            const char* install_state=!profile.installed?"":profile.complete?(profile.managed?_("Installed"):_("Installed outside this app")):(profile.managed?_("Partially installed"):_("Partially installed outside this app"));
            std::string subtitle=std::string(profile_description)+" • "+_("Packages: ")+profile.packages+(profile.installed?std::string(" • ")+install_state:"")+(profile.update_available?std::string(" • ")+_("Update available"):"");
            adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
            GtkWidget* actions=gtk_box_new(GTK_ORIENTATION_HORIZONTAL,6);
            gtk_widget_set_valign(actions,GTK_ALIGN_CENTER);
            if(profile.installed){
                if(!profile.complete){
                    GtkWidget* repair=gtk_button_new_with_label(_("Install missing"));
                    gtk_widget_add_css_class(repair,"suggested-action");
                    gtk_widget_add_css_class(repair,"pill");
                    g_signal_connect_data(repair,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                        auto* selected=static_cast<Profile*>(data);
                        std::string preview=std::string(_("Already installed packages will be kept; only missing packages will be installed."))+"\n\n"+_("Packages: ")+selected->missing_packages;if(!selected->dkms_ready){if(!selected->header_packages.empty())preview+="\n\n"+_("Matching kernel headers: ")+selected->header_packages;else if(!selected->headers_identified)preview+="\n\n"+_("The matching kernel headers could not be identified automatically; install the exact headers package for the running kernel.");}confirm_action(GTK_WINDOW(state.window),_("Complete driver profile?"),preview.c_str(),"install",selected->id);
                    }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_box_append(GTK_BOX(actions),repair);
                }
                if(profile.update_available){
                    GtkWidget* update=gtk_button_new_with_label(_("Update"));
                    gtk_widget_add_css_class(update,"suggested-action");
                    gtk_widget_add_css_class(update,"pill");
                    g_signal_connect_data(update,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);confirm_action(GTK_WINDOW(state.window),_("Update driver packages?"),_("Only installed packages belonging to this profile will be updated."),"update",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_box_append(GTK_BOX(actions),update);
                }
                if(profile.managed){
                    GtkWidget* remove=gtk_button_new_with_label(_("Remove"));
                    gtk_widget_add_css_class(remove,"destructive-action");
                    gtk_widget_add_css_class(remove,"pill");
                    g_signal_connect_data(remove,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);std::string preview=std::string(_("This will remove only packages installed by Parch Driver Manager for this profile."))+"\n\n"+_("Packages: ")+selected->owned_packages;if(selected->name.rfind("NVIDIA",0)==0)preview+="\n\n"+_("Managed NVIDIA boot configuration is removed only when no other NVIDIA driver profile remains.");const std::string shared=shared_packages_preview(*selected);if(!shared.empty())preview+="\n\n"+_("Shared packages will be kept: ")+shared;confirm_action(GTK_WINDOW(state.window),_("Remove driver?"),preview.c_str(),"remove",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_box_append(GTK_BOX(actions),remove);
                }
                if(profile.complete&&!profile.module.empty()){
                    GtkWidget* toggle=gtk_button_new_with_label(profile.module_disabled?_("Enable"):_("Disable"));
                    gtk_widget_add_css_class(toggle,"pill");
                    g_signal_connect_data(toggle,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);const bool disabled=selected->module_disabled;confirm_action(GTK_WINDOW(state.window),disabled?_("Enable kernel module?"):_("Disable kernel module?"),disabled?_("The module blacklist entry will be removed and the module loaded."):_("The module will be blacklisted and unloaded."),disabled?"enable":"disable",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_box_append(GTK_BOX(actions),toggle);
                }
            }else{
                GtkWidget* install=gtk_button_new_with_label(_("Install"));
                gtk_widget_add_css_class(install,"suggested-action");
                gtk_widget_add_css_class(install,"pill");
                g_signal_connect_data(install,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);std::string preview=std::string(_("Required packages will be installed using the system package manager."))+"\n\n"+_("Packages: ")+selected->missing_packages;if(!selected->dkms_ready){if(!selected->header_packages.empty())preview+="\n\n"+_("Matching kernel headers: ")+selected->header_packages;else if(!selected->headers_identified)preview+="\n\n"+_("The matching kernel headers could not be identified automatically; install the exact headers package for the running kernel.");}if(selected->name.rfind("NVIDIA",0)==0)preview+="\n\n"+_("NVIDIA setup may also install the PRIME helper on hybrid systems.");const std::string shared=shared_packages_preview(*selected);if(!shared.empty())preview+="\n\n"+_("Already shared with installed profiles: ")+shared;confirm_action(GTK_WINDOW(state.window),_("Install driver?"),preview.c_str(),"install",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                gtk_box_append(GTK_BOX(actions),install);
            }
            adw_action_row_add_suffix(ADW_ACTION_ROW(row),actions);
            gtk_list_box_append(GTK_LIST_BOX(list),row);
        }
        gtk_box_append(GTK_BOX(box),group);
    }
    gtk_stack_add_named(state.stack,scroll,title);
}
void usb_page(JsonObject* root){
    profile_page("USB",_("USB"),_("Connected USB devices, phone file-transfer support and adapter driver management"),root);
}

void save_text_dialog(const std::string& title,const std::string& filename,const std::string& contents){
    GtkFileChooserNative* chooser=gtk_file_chooser_native_new(title.c_str(),GTK_WINDOW(state.window),GTK_FILE_CHOOSER_ACTION_SAVE,_("Save"),_("Cancel"));
    gtk_file_chooser_set_current_name(GTK_FILE_CHOOSER(chooser),filename.c_str());
    g_signal_connect_data(chooser,"response",G_CALLBACK(+[](GtkNativeDialog* dialog,int response,gpointer data){
        auto* contents=static_cast<std::string*>(data);
        if(response==GTK_RESPONSE_ACCEPT){
            GFile* file=gtk_file_chooser_get_file(GTK_FILE_CHOOSER(dialog));
            gchar* path=file?g_file_get_path(file):nullptr;
            if(path){
                GError* error=nullptr;
                if(g_file_set_contents(path,contents->data(),static_cast<gssize>(contents->size()),&error))toast(_("File saved successfully"));
                else{toast(error?error->message:_("Unable to save file"));if(error)g_error_free(error);}
            }
            g_free(path);
            if(file)g_object_unref(file);
        }
        gtk_native_dialog_destroy(dialog);
        g_object_unref(dialog);
    }),new std::string(contents),+[](gpointer data,GClosure*){delete static_cast<std::string*>(data);},G_CONNECT_DEFAULT);
    gtk_native_dialog_show(GTK_NATIVE_DIALOG(chooser));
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
        add_info_row(env,_("Architecture"),member(sys,"architecture"));
        add_info_row(env,_("Kernel Flavor"),member(sys,"kernel_flavor"));
        add_info_row(env,_("Hostname"),member(sys,"hostname"));
        add_info_row(env,_("Display Server"),member(sys,"session"));
        if(member(sys,"chassis","")!="")add_info_row(env,_("Chassis"),member(sys,"chassis"));
        gtk_box_append(GTK_BOX(box),env);
        GtkWidget* features=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(features),_("Platform Features"));
        add_info_row(features,_("Hybrid Graphics"),member(sys,"hybrid_graphics")=="true"?_("Enabled"):_("Disabled"));
        const std::string secure_state=member(sys,"secure_boot","unknown");
        add_info_row(features,_("Secure Boot"),secure_state=="true"?_("Enabled"):secure_state=="false"?_("Disabled"):_("Unknown"));
        gtk_box_append(GTK_BOX(box),features);
        GtkWidget* diagnostics=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(diagnostics),_("GPU Diagnostics"));
        add_info_row(diagnostics,_("Detected adapters"),member(gpu,"vendor")+" • "+member(gpu,"model",""));
        JsonArray* adapters=json_object_get_array_member(gpu,"adapters");
        if(adapters)for(guint i=0;i<json_array_get_length(adapters);++i){
            JsonObject* adapter=json_array_get_object_element(adapters,i);
            std::string label=member(adapter,"name");
            const std::string pci=member(adapter,"pci_id","");
            const std::string driver=member(adapter,"driver",_("No active kernel driver"));
            if(!pci.empty())label+=" ["+pci+"]";
            add_info_row(diagnostics,label,member(adapter,"vendor")+" • "+driver);
        }
        std::string opengl=member(gpu,"opengl",_("Not available"));
        std::string vulkan=member(gpu,"vulkan",_("Not available"));
        if(opengl.size()>240)opengl.resize(240);
        if(vulkan.size()>240)vulkan.resize(240);
        add_info_row(diagnostics,_("OpenGL"),opengl.empty()?_("Not available"):opengl);
        add_info_row(diagnostics,_("Vulkan"),vulkan.empty()?_("Not available"):vulkan);
        JsonArray* devices=json_object_get_array_member(root,"devices");
        if(devices)for(guint i=0;i<json_array_get_length(devices);++i){
            JsonObject* d=json_array_get_object_element(devices,i);
            if(member(d,"category","")=="GPU"){
                add_info_row(diagnostics,member(d,"name"),member(d,"driver",_("No active kernel driver")));
            }
        }
        add_info_row(diagnostics,_("Kernel headers"),member(sys,"kernel_headers_available"));
        add_info_row(diagnostics,_("Secure Boot"),member(sys,"secure_boot"));
        JsonObject* nvidia=json_object_get_object_member(root,"nvidia");
        if(nvidia&&member(nvidia,"detected","false")=="true"){
            std::string smi=member(nvidia,"nvidia_smi","");
            std::string smi_error=member(nvidia,"nvidia_smi_error","");
            add_info_row(diagnostics,_("NVIDIA management status"),smi.empty()?(smi_error.empty()?_("Not available"):smi_error):smi);
            add_info_row(diagnostics,_("NVIDIA module"),member(nvidia,"nvidia_module_loaded"));
            add_info_row(diagnostics,_("Nouveau conflict"),member(nvidia,"nouveau_module_loaded"));
            add_info_row(diagnostics,_("DRM modeset"),member(nvidia,"nvidia_drm_modeset",_("Not available")));
            add_info_row(diagnostics,_("DKMS status"),member(nvidia,"dkms_status",_("Not available")));
            add_info_row(diagnostics,_("PRIME helper"),member(nvidia,"prime_run_available"));
        }
        gtk_box_append(GTK_BOX(box),diagnostics);
        std::string report="Parch Driver Manager diagnostic report\n";
        report+="OS: "+member(sys,"os")+"\nKernel: "+member(sys,"kernel")+"\nArchitecture: "+member(sys,"architecture")+"\nSession: "+member(sys,"session")+"\n";
        report+="GPU: "+member(gpu,"vendor")+" / "+member(gpu,"model")+"\n";
        if(adapters)for(guint i=0;i<json_array_get_length(adapters);++i){
            JsonObject* adapter=json_array_get_object_element(adapters,i);
            report+="Adapter: "+member(adapter,"name")+" | "+member(adapter,"pci_id","")+" | "+member(adapter,"driver",_("Unknown"))+"\n";
        }
        report+="Kernel headers: "+member(sys,"kernel_headers_available")+"\nSecure Boot: "+member(sys,"secure_boot")+"\n";
        report+="USB devices: "+member(json_object_get_object_member(root,"usb"),"count","0")+"\n";
        JsonArray* all_devices=json_object_get_array_member(root,"devices");
        if(all_devices)for(guint i=0;i<json_array_get_length(all_devices);++i){
            JsonObject* device=json_array_get_object_element(all_devices,i);
            report+="Device: "+member(device,"category")+" | "+member(device,"name")+" | "+member(device,"driver",_("Unknown"))+"\n";
        }
        report+="OpenGL: "+member(gpu,"opengl",_("Not available"))+"\nVulkan: "+member(gpu,"vulkan",_("Not available"))+"\n";
        GtkWidget* copy_report=gtk_button_new_with_label(_("Copy diagnostic report"));
        gtk_widget_add_css_class(copy_report,"pill");
        g_signal_connect_data(copy_report,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
            auto* text=static_cast<std::string*>(data);
            gdk_clipboard_set_text(gdk_display_get_clipboard(gdk_display_get_default()),text->c_str());
        }),new std::string(report),+[](gpointer data,GClosure*){delete static_cast<std::string*>(data);},G_CONNECT_DEFAULT);
        gtk_box_append(GTK_BOX(box),copy_report);
        GtkWidget* save_report=gtk_button_new_with_label(_("Save diagnostic report"));
        gtk_widget_add_css_class(save_report,"pill");
        g_signal_connect_data(save_report,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
            save_text_dialog(_("Save diagnostic report"),"parch-driver-manager-diagnostics.txt",*static_cast<std::string*>(data));
        }),new std::string(report),+[](gpointer data,GClosure*){delete static_cast<std::string*>(data);},G_CONNECT_DEFAULT);
        gtk_box_append(GTK_BOX(box),save_report);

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
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(operations),_("Create, restore or remove a driver package snapshot."));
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
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(operations),actions);
    gtk_box_append(GTK_BOX(box),operations);
    GtkWidget* group=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),_("Existing Backups"));
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(group),_("Select a snapshot to restore or delete it."));
    state.backup_list=GTK_LIST_BOX(gtk_list_box_new());
    gtk_list_box_set_selection_mode(state.backup_list,GTK_SELECTION_SINGLE);
    gtk_widget_add_css_class(GTK_WIDGET(state.backup_list),"boxed-list");
    g_signal_connect(state.backup_list,"row-selected",G_CALLBACK(+[](GtkListBox*,GtkListBoxRow* row,gpointer){state.selected_backup.clear();if(row){GtkWidget* child=gtk_list_box_row_get_child(row);const char* path=static_cast<const char*>(g_object_get_data(G_OBJECT(child),"backup-path"));if(path)state.selected_backup=path;}}),nullptr);
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),GTK_WIDGET(state.backup_list));
    gtk_box_append(GTK_BOX(box),group);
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
void logs_page(){GtkWidget* scroll=page_shell();GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));GtkWidget* header=gtk_box_new(GTK_ORIENTATION_HORIZONTAL,8);GtkWidget* label=gtk_label_new(_("Operation Log"));gtk_widget_add_css_class(label,"title-3");gtk_widget_set_hexpand(label,TRUE);gtk_label_set_xalign(GTK_LABEL(label),0);gtk_box_append(GTK_BOX(header),label);GtkWidget* copy=gtk_button_new_with_label(_("Copy Logs"));
g_signal_connect(copy,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){gdk_clipboard_set_text(gdk_display_get_clipboard(gdk_display_get_default()),state.logs.c_str());toast(_("Logs copied to clipboard"));}),nullptr);
gtk_box_append(GTK_BOX(header),copy);
GtkWidget* save=gtk_button_new_with_label(_("Save Logs"));
g_signal_connect(save,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){save_text_dialog(_("Save operation logs"),"parch-driver-manager-logs.txt",state.logs);}),nullptr);
gtk_box_append(GTK_BOX(header),save);
GtkWidget* clear=gtk_button_new_with_label(_("Clear Logs"));g_signal_connect(clear,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){state.logs.clear();save_logs();update_log_buffer();}),nullptr);gtk_box_append(GTK_BOX(header),clear);gtk_box_append(GTK_BOX(box),header);
GtkWidget* search=gtk_entry_new();
gtk_entry_set_placeholder_text(GTK_ENTRY(search),_("Search logs"));
state.log_filter.clear();
g_signal_connect(search,"changed",G_CALLBACK(+[](GtkEditable* entry,gpointer){
    const char* query=gtk_editable_get_text(entry);
    state.log_filter=query?query:"";
    update_log_buffer();
}),nullptr);
update_log_buffer();
gtk_box_append(GTK_BOX(box),search);
GtkWidget* frame=gtk_scrolled_window_new();gtk_scrolled_window_set_min_content_height(GTK_SCROLLED_WINDOW(frame),360);gtk_widget_add_css_class(frame,"card");GtkWidget* view=gtk_text_view_new();gtk_text_view_set_editable(GTK_TEXT_VIEW(view),FALSE);gtk_text_view_set_monospace(GTK_TEXT_VIEW(view),TRUE);gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(view),GTK_WRAP_WORD_CHAR);gtk_text_view_set_top_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_bottom_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_left_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_right_margin(GTK_TEXT_VIEW(view),12);state.log_buffer=gtk_text_view_get_buffer(GTK_TEXT_VIEW(view));gtk_text_buffer_set_text(state.log_buffer,state.logs.c_str(),-1);gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(frame),view);gtk_box_append(GTK_BOX(box),frame);gtk_stack_add_named(state.stack,scroll,"Logs");}
void update_sidebar();
void render_all(JsonNode* snapshot,const std::string& selected){
    while(GtkWidget* child=gtk_widget_get_first_child(GTK_WIDGET(state.stack)))gtk_stack_remove(state.stack,child);
    state.backup_list=nullptr;
    JsonObject* root=snapshot&&JSON_NODE_HOLDS_OBJECT(snapshot)?json_node_get_object(snapshot):nullptr;
    if(root){
        JsonObject* gpu=json_object_get_object_member(root,"gpu");
        JsonObject* sys=json_object_get_object_member(root,"system");
        state.sidebar_subtitles[0]=member(gpu,"vendor","Graphics");
        const std::string model=member(gpu,"model","");
        if(!model.empty())state.sidebar_subtitles[0]+=" ("+model+")";
        JsonArray* devices=json_object_get_array_member(root,"devices");
        guint networks=0;bool bluetooth_active=false;
        if(devices)for(guint i=0;i<json_array_get_length(devices);++i){
            JsonObject* device=json_array_get_object_element(devices,i);
            const std::string category=member(device,"category","");
            const std::string function_category=member(device,"function_category","");
            if(category=="Network"||function_category=="Network")++networks;
            if((category=="Bluetooth"||function_category=="Bluetooth")&&(member(device,"service_active","")=="true"||member(device,"driver","")!=""))bluetooth_active=true;
        }
        state.sidebar_subtitles[1]=std::to_string(networks)+" "+_("device(s)");
        state.sidebar_subtitles[2]="PipeWire / ALSA";
        if(!bluetooth_active)bluetooth_active=std::any_of(state.profiles.begin(),state.profiles.end(),[](const Profile& profile){return profile.category=="Bluetooth"&&profile.installed;});
        state.sidebar_subtitles[3]=bluetooth_active?_("Active"):_("Disabled");
        JsonObject* usb=json_object_get_object_member(root,"usb");
        state.sidebar_subtitles[4]=member(usb,"count","0")+" "+_("device(s)");
        state.sidebar_subtitles[5]=member(sys,"os","Parch GNU/Linux");
        state.sidebar_subtitles[6]=_("Driver backups");
        state.sidebar_subtitles[7]=_("Operation logs");
    }
    profile_page("GPU",_("GPU"),_("Graphics adapters detected by system prober"),root);
    profile_page("Network",_("Network"),_("Network interfaces detected by system prober"),root);
    profile_page("Audio",_("Audio"),_("Audio cards and controllers detected"),root);
    profile_page("Bluetooth",_("Bluetooth"),_("Bluetooth controllers and USB adapters"),root);
    usb_page(root);
    info_page(root);
    backup_page();
    logs_page();
    update_sidebar();
    if(gtk_stack_get_child_by_name(state.stack,selected.c_str()))gtk_stack_set_visible_child_name(state.stack,selected.c_str());
}
void refresh_all(bool notify){
    if(state.busy||state.shutting_down.load())return;
    pdm_invalidate_hardware_cache();
    if(state.worker.joinable())state.worker.join();
    const char* visible=gtk_stack_get_visible_child_name(state.stack);
    const std::string selected=visible?visible:"GPU";
    set_busy(true);
    try{
        state.worker=std::thread([selected,notify](){
            char* profiles=nullptr;char* snapshot=nullptr;
            try{profiles=pdm_profiles_json("ALL");snapshot=pdm_snapshot_json();}catch(...){}
            struct RefreshResult{char* profiles;char* snapshot;std::string selected;bool notify;};
            auto* data=new RefreshResult{profiles,snapshot,selected,notify};
            if(state.shutting_down.load()){
                if(profiles)pdm_free_string(profiles);if(snapshot)pdm_free_string(snapshot);delete data;return;
            }
            g_idle_add_full(G_PRIORITY_DEFAULT,+[](gpointer ptr)->gboolean{
                auto* result=static_cast<RefreshResult*>(ptr);
                if(state.shutting_down.load()){
                    if(result->profiles)pdm_free_string(result->profiles);
                    if(result->snapshot)pdm_free_string(result->snapshot);
                    delete result;return G_SOURCE_REMOVE;
                }
                state.profiles=parse_profiles(result->profiles);
                JsonNode* root=parse_json(result->snapshot);
                render_all(root,result->selected);
                if(root)json_node_unref(root);
                set_busy(false);
                if(result->notify)toast(_("Hardware information refreshed"));
                delete result;
                return G_SOURCE_REMOVE;
            },data,nullptr);
        });
    }catch(...){set_busy(false);toast(_("Unable to start hardware discovery."));}
}

void select_page(GtkListBoxRow* row){if(!row)return;GtkWidget* child=gtk_list_box_row_get_child(row);const char* name=adw_preferences_row_get_title(ADW_PREFERENCES_ROW(child));gtk_stack_set_visible_child_name(state.stack,name);const char* subtitle=_("Parch Driver Manager");if(g_str_equal(name,_("GPU")))subtitle=_("Graphics Drivers");else if(g_str_equal(name,_("Network")))subtitle=_("Network Interfaces");else if(g_str_equal(name,_("Audio")))subtitle=_("Audio Stack");else if(g_str_equal(name,_("Bluetooth")))subtitle=_("Bluetooth Services");else if(g_str_equal(name,_("System Info")))subtitle=_("Hardware and OS Details");else if(g_str_equal(name,_("Backup")))subtitle=_("Manage driver backups");else if(g_str_equal(name,_("Logs")))subtitle=_("Activity and Event Logs");else if(g_str_equal(name,_("USB")))subtitle=_("Connected USB Devices");adw_window_title_set_title(state.content_title,name);adw_window_title_set_subtitle(state.content_title,subtitle);if(adw_overlay_split_view_get_collapsed(state.split))adw_overlay_split_view_set_show_sidebar(state.split,FALSE);}
void build_sidebar(){
    state.sidebar=GTK_LIST_BOX(gtk_list_box_new());
    gtk_list_box_set_selection_mode(state.sidebar,GTK_SELECTION_SINGLE);
    gtk_widget_add_css_class(GTK_WIDGET(state.sidebar),"navigation-sidebar");
    gtk_widget_add_css_class(GTK_WIDGET(state.sidebar),"boxed-list");
    gtk_widget_set_vexpand(GTK_WIDGET(state.sidebar),TRUE);
    const std::array<std::array<const char*,3>,8> pages{{{{_("GPU"),"video-display-symbolic",_("Graphics Drivers")}},{{_("Network"),"network-wireless-symbolic",_("Network Interfaces")}},{{_("Audio"),"audio-card-symbolic",_("Audio Stack")}},{{_("Bluetooth"),"bluetooth-symbolic",_("Bluetooth Services")}},{{_("USB"),"drive-removable-media-symbolic",_("Connected USB Devices")}},{{_("System Info"),"preferences-system-symbolic",_("Hardware and OS Details")}},{{_("Backup"),"drive-harddisk-symbolic",_("Manage driver backups")}},{{_("Logs"),"text-x-generic-symbolic",_("Activity and Event Logs")}}}};
    state.sidebar_rows.clear();
    for(guint i=0;i<pages.size();++i){
        const auto& item=pages[i];
        GtkWidget* row=adw_action_row_new();
        adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),item[0]);
        adw_action_row_set_subtitle(ADW_ACTION_ROW(row),item[2]);
        GtkWidget* icon=gtk_image_new_from_icon_name(item[1]);
        adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);
        if(i<4){GtkWidget* status=gtk_image_new_from_icon_name("emblem-ok-symbolic");gtk_widget_add_css_class(status,"success-icon");adw_action_row_add_suffix(ADW_ACTION_ROW(row),status);}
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
void show_shortcuts(){
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_INFO,GTK_BUTTONS_CLOSE,"%s",_("Keyboard Shortcuts"));
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("Ctrl + R  Refresh hardware\nCtrl + Q  Quit application\nF1 / Ctrl + ?  Show keyboard shortcuts"));
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* d,int,gpointer){gtk_window_destroy(GTK_WINDOW(d));}),nullptr);
    gtk_window_present(GTK_WINDOW(dialog));
}
GtkWidget* settings_menu(){GtkWidget* pop=gtk_popover_new();GtkWidget* box=gtk_box_new(GTK_ORIENTATION_VERTICAL,6);gtk_widget_set_margin_top(box,10);gtk_widget_set_margin_bottom(box,10);gtk_widget_set_margin_start(box,10);gtk_widget_set_margin_end(box,10);
    GtkWidget* theme_label=gtk_label_new(_("Appearance"));gtk_label_set_xalign(GTK_LABEL(theme_label),0);gtk_box_append(GTK_BOX(box),theme_label);
    const std::array<std::pair<const char*,const char*>,3> themes{{{_("System"),"auto"},{_("Light"),"light"},{_("Dark"),"dark"}}};
    for(auto [label,value]:themes){GtkWidget* b=gtk_button_new_with_label(label);gtk_widget_add_css_class(b,"flat");g_signal_connect(b,"clicked",G_CALLBACK(+[](GtkButton* b,gpointer data){save_pref("theme",static_cast<const char*>(data));apply_theme();gtk_popover_popdown(GTK_POPOVER(gtk_widget_get_ancestor(GTK_WIDGET(b),GTK_TYPE_POPOVER)));}),const_cast<char*>(value));gtk_box_append(GTK_BOX(box),b);}
    GtkWidget* divider=gtk_separator_new(GTK_ORIENTATION_HORIZONTAL);gtk_box_append(GTK_BOX(box),divider);GtkWidget* lang=gtk_label_new(_("Language (restart required)"));gtk_label_set_xalign(GTK_LABEL(lang),0);gtk_box_append(GTK_BOX(box),lang);
    const std::array<std::pair<const char*,const char*>,2> languages{{{"English","en"},{"فارسی","fa"}}};for(auto [label,value]:languages){GtkWidget* b=gtk_button_new_with_label(label);gtk_widget_add_css_class(b,"flat");g_signal_connect(b,"clicked",G_CALLBACK(+[](GtkButton* b,gpointer data){save_pref("language",static_cast<const char*>(data));gtk_popover_popdown(GTK_POPOVER(gtk_widget_get_ancestor(GTK_WIDGET(b),GTK_TYPE_POPOVER)));toast(_("Restart the application to apply the language change."));}),const_cast<char*>(value));gtk_box_append(GTK_BOX(box),b);}
    gtk_box_append(GTK_BOX(box),gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));GtkWidget* shortcuts=gtk_button_new_with_label(_("Keyboard Shortcuts"));gtk_widget_add_css_class(shortcuts,"flat");g_signal_connect(shortcuts,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){show_shortcuts();}),nullptr);gtk_box_append(GTK_BOX(box),shortcuts);GtkWidget* about=gtk_button_new_with_label(_("About Parch Driver Manager"));gtk_widget_add_css_class(about,"flat");g_signal_connect(about,"clicked",G_CALLBACK(+[](GtkButton* b,gpointer){AdwAboutWindow* w=ADW_ABOUT_WINDOW(adw_about_window_new());adw_about_window_set_application_name(w,_("Parch Driver Manager"));adw_about_window_set_application_icon(w,APP_ID);adw_about_window_set_version(w,"2.0.0");adw_about_window_set_developer_name(w,"Parch GNU/Linux");adw_about_window_set_website(w,"https://github.com/Arvinkheradmand/Parch-Driver-Manager");adw_about_window_set_issue_url(w,"https://github.com/Arvinkheradmand/Parch-Driver-Manager/issues");adw_about_window_set_license_type(w,GTK_LICENSE_GPL_3_0);gtk_window_set_transient_for(GTK_WINDOW(w),GTK_WINDOW(state.window));gtk_window_present(GTK_WINDOW(w));}),nullptr);gtk_box_append(GTK_BOX(box),about);GtkWidget* quit=gtk_button_new_with_label(_("Quit"));gtk_widget_add_css_class(quit,"flat");g_signal_connect(quit,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){g_application_quit(G_APPLICATION(state.app));}),nullptr);gtk_box_append(GTK_BOX(box),quit);
    gtk_popover_set_child(GTK_POPOVER(pop),box);return pop;
}
void apply_css();
void activate(GApplication* app,gpointer){if(state.window){gtk_window_present(GTK_WINDOW(state.window));return;}state.window=ADW_APPLICATION_WINDOW(adw_application_window_new(GTK_APPLICATION(app)));apply_theme();apply_css();gtk_window_set_title(GTK_WINDOW(state.window),_("Parch Driver Manager"));const int saved_w=std::max(360,g_key_file_get_integer(preferences,"Window","width",nullptr));const int saved_h=std::max(500,g_key_file_get_integer(preferences,"Window","height",nullptr));gtk_window_set_default_size(GTK_WINDOW(state.window),saved_w>360?saved_w:950,saved_h>500?saved_h:680);if(g_key_file_get_boolean(preferences,"Window","maximized",nullptr))gtk_window_maximize(GTK_WINDOW(state.window));GSimpleAction* refresh_action=g_simple_action_new("refresh",nullptr);g_signal_connect(refresh_action,"activate",G_CALLBACK(+[](GSimpleAction*,GVariant*){refresh_all(true);}),nullptr);g_action_map_add_action(G_ACTION_MAP(state.window),G_ACTION(refresh_action));g_object_unref(refresh_action);static const char* refresh_accels[]={"<primary>r",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(state.app),"win.refresh",refresh_accels);
    g_signal_connect(state.window,"close-request",G_CALLBACK(+[](GtkWindow* w,gpointer){g_key_file_set_boolean(preferences,"Window","maximized",gtk_window_is_maximized(w));if(!gtk_window_is_maximized(w)){g_key_file_set_integer(preferences,"Window","width",gtk_widget_get_width(GTK_WIDGET(w)));g_key_file_set_integer(preferences,"Window","height",gtk_widget_get_height(GTK_WIDGET(w)));}gsize n=0;gchar* data=g_key_file_to_data(preferences,&n,nullptr);gchar* dir=g_path_get_dirname(preference_path.c_str());g_mkdir_with_parents(dir,0700);g_file_set_contents(preference_path.c_str(),data,static_cast<gssize>(n),nullptr);g_free(dir);g_free(data);return FALSE;}),nullptr);
    AdwToastOverlay* overlay=ADW_TOAST_OVERLAY(adw_toast_overlay_new());adw_application_window_set_content(state.window,GTK_WIDGET(overlay));state.split=ADW_OVERLAY_SPLIT_VIEW(adw_overlay_split_view_new());adw_overlay_split_view_set_min_sidebar_width(state.split,240);adw_overlay_split_view_set_max_sidebar_width(state.split,300);adw_overlay_split_view_set_show_sidebar(state.split,TRUE);adw_toast_overlay_set_child(overlay,GTK_WIDGET(state.split));
    GtkWidget* sidebar=gtk_box_new(GTK_ORIENTATION_VERTICAL,8);gtk_widget_set_margin_top(sidebar,8);gtk_widget_set_margin_bottom(sidebar,8);gtk_widget_set_margin_start(sidebar,8);gtk_widget_set_margin_end(sidebar,8);GtkWidget* side_header=adw_header_bar_new();GtkWidget* side_title=adw_window_title_new(_("Parch Drivers"),_("Categories"));adw_header_bar_set_title_widget(ADW_HEADER_BAR(side_header),side_title);GtkWidget* side_refresh=gtk_button_new_from_icon_name("view-refresh-symbolic");gtk_widget_add_css_class(side_refresh,"flat");gtk_widget_set_tooltip_text(side_refresh,_("Refresh hardware detection"));g_signal_connect(side_refresh,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){refresh_all();toast(_("Hardware information refreshed"));}),nullptr);adw_header_bar_pack_start(ADW_HEADER_BAR(side_header),side_refresh);gtk_box_append(GTK_BOX(sidebar),side_header);GtkWidget* side_scroll=gtk_scrolled_window_new();gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(side_scroll),GTK_POLICY_NEVER,GTK_POLICY_AUTOMATIC);gtk_widget_set_vexpand(side_scroll,TRUE);build_sidebar();gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(side_scroll),GTK_WIDGET(state.sidebar));gtk_box_append(GTK_BOX(sidebar),side_scroll);adw_overlay_split_view_set_sidebar(state.split,sidebar);
    GtkWidget* content=gtk_box_new(GTK_ORIENTATION_VERTICAL,0);GtkWidget* header=adw_header_bar_new();GtkWidget* title=adw_window_title_new(_("Select a Category"),_("Parch Driver Manager"));state.content_title=ADW_WINDOW_TITLE(title);adw_header_bar_set_title_widget(ADW_HEADER_BAR(header),title);GtkWidget* toggle=gtk_button_new_from_icon_name("sidebar-show-symbolic");gtk_widget_add_css_class(toggle,"flat");g_signal_connect(toggle,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){adw_overlay_split_view_set_show_sidebar(state.split,!adw_overlay_split_view_get_show_sidebar(state.split));}),nullptr);adw_header_bar_pack_start(ADW_HEADER_BAR(header),toggle);GtkWidget* menu=gtk_menu_button_new();gtk_menu_button_set_icon_name(GTK_MENU_BUTTON(menu),"open-menu-symbolic");gtk_menu_button_set_popover(GTK_MENU_BUTTON(menu),settings_menu());adw_header_bar_pack_end(ADW_HEADER_BAR(header),menu);gtk_box_append(GTK_BOX(content),header);state.progress=GTK_PROGRESS_BAR(gtk_progress_bar_new());gtk_widget_set_visible(GTK_WIDGET(state.progress),FALSE);gtk_box_append(GTK_BOX(content),GTK_WIDGET(state.progress));state.stack=GTK_STACK(gtk_stack_new());gtk_stack_set_transition_type(state.stack,GTK_STACK_TRANSITION_TYPE_CROSSFADE);gtk_stack_set_transition_duration(state.stack,200);gtk_widget_set_vexpand(GTK_WIDGET(state.stack),TRUE);gtk_box_append(GTK_BOX(content),GTK_WIDGET(state.stack));adw_overlay_split_view_set_content(state.split,content);refresh_all();gtk_list_box_select_row(state.sidebar,gtk_list_box_get_row_at_index(state.sidebar,0));gtk_window_present(GTK_WINDOW(state.window));
}
void apply_css(){GtkCssProvider* css=gtk_css_provider_new();gtk_css_provider_load_from_data(css,".navigation-sidebar row { min-height:48px; padding:6px 12px; border-radius:8px; margin:2px 6px; } .navigation-sidebar row label.title { font-weight:600; font-size:0.95em; } .navigation-sidebar row label.subtitle { font-size:0.8em; opacity:0.7; } .navigation-sidebar row image { margin-right:8px; opacity:0.85; } .success-icon { color:@success_color; } .warning-icon { color:@warning_color; } .error-icon { color:@error_color; } .card { background:@card_bg_color; border-radius:12px; padding:4px; border:1px solid @card_shade_color; } .status-badge { padding:2px 8px; border-radius:12px; font-size:0.8em; font-weight:600; } .pill { border-radius:9999px; padding:4px 16px; font-weight:600; }",-1);gtk_style_context_add_provider_for_display(gdk_display_get_default(),GTK_STYLE_PROVIDER(css),GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);g_object_unref(css);}
}
int main(int argc,char** argv){preferences=g_key_file_new();gchar* config=g_build_filename(g_get_user_config_dir(),"parch-driver-manager","settings.ini",nullptr);preference_path=config;g_free(config);g_key_file_load_from_file(preferences,preference_path.c_str(),G_KEY_FILE_KEEP_COMMENTS,nullptr);load_logs();setlocale(LC_ALL,"");
    const char* env_language=g_getenv("PARCH_DM_LANG");
    std::string language=(env_language&&*env_language)?env_language:pref("language","");
    if(language.empty()){
        const char* system_language=setlocale(LC_MESSAGES,nullptr);
        if(!system_language||!*system_language)system_language=g_getenv("LANG");
        if(system_language)language=system_language;
    }
    const auto separator=language.find_first_of("_.@-");
    if(separator!=std::string::npos)language.resize(separator);
    if(language!="fa"&&language!="en")language="en";
    g_setenv("LANGUAGE",language.c_str(),TRUE);
    const bool rtl=language=="fa";
    if(!setlocale(LC_MESSAGES,"")||std::string(setlocale(LC_MESSAGES,nullptr))=="C")setlocale(LC_ALL,"C.UTF-8");
    gtk_widget_set_default_direction(rtl?GTK_TEXT_DIR_RTL:GTK_TEXT_DIR_LTR);const char* locale_dir="/usr/share/locale";if(g_getenv("FLATPAK_ID"))locale_dir="/app/share/locale";else if(g_getenv("APPDIR")){static std::string path=std::string(g_getenv("APPDIR"))+"/usr/share/locale";locale_dir=path.c_str();}bindtextdomain("parch-driver-manager",locale_dir);bind_textdomain_codeset("parch-driver-manager","UTF-8");textdomain("parch-driver-manager");AdwApplication* app=ADW_APPLICATION(adw_application_new(APP_ID,G_APPLICATION_DEFAULT_FLAGS));state.app=GTK_APPLICATION(app);GSimpleAction* quit_action=g_simple_action_new("quit",nullptr);g_signal_connect(quit_action,"activate",G_CALLBACK(+[](GSimpleAction*,GVariant*){g_application_quit(G_APPLICATION(state.app));}),nullptr);g_action_map_add_action(G_ACTION_MAP(app),G_ACTION(quit_action));g_object_unref(quit_action);static const char* quit_accels[]={"<primary>q",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(app),"app.quit",quit_accels);GSimpleAction* shortcuts_action=g_simple_action_new("shortcuts",nullptr);g_signal_connect(shortcuts_action,"activate",G_CALLBACK(+[](GSimpleAction*,GVariant*){show_shortcuts();}),nullptr);g_action_map_add_action(G_ACTION_MAP(app),G_ACTION(shortcuts_action));g_object_unref(shortcuts_action);static const char* shortcuts_accels[]={"<primary>question","F1",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(app),"app.shortcuts",shortcuts_accels);g_signal_connect(app,"activate",G_CALLBACK(activate),nullptr);int status=g_application_run(G_APPLICATION(app),argc,argv);state.shutting_down.store(true);if(state.worker.joinable())state.worker.join();while(g_main_context_pending(nullptr))g_main_context_iteration(nullptr,FALSE);g_object_unref(app);g_key_file_unref(preferences);return status;}
