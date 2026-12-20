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
#include <deque>
#include <utility>
#include <iomanip>
#include <sstream>

namespace {
constexpr const char* APP_ID = "com.parchlinux.DriverManager";
struct Profile { guint id{}; guint removable_count{}, installed_count{}; std::string category, name, description, module, packages, source, aur_package; bool installed{}, any_installed{}, module_disabled{}, service_managed{}, service_active{}; };
struct PackageTask { std::function<char*()> work; std::string prefix; bool refresh{}; };
struct AppState {
    GtkApplication* app{};
    AdwApplicationWindow* window{};
    AdwOverlaySplitView* split{};
    AdwWindowTitle* content_title{};
    GtkListBox* sidebar{};
    GtkStack* stack{};
    GtkProgressBar* progress{};
    GtkWidget* cancel_queue_button{};
    GtkTextBuffer* log_buffer{};
    GtkListBox* backup_list{};
    std::string selected_backup;
    std::vector<Profile> profiles;
    std::vector<AdwActionRow*> sidebar_rows;
    std::array<std::string,10> sidebar_subtitles;
    guint active_operations{};
    bool package_transaction_running{};
    bool operation_planning{};
    std::deque<PackageTask> package_queue;
    bool database_update_running{};
    bool refresh_running{};
    bool refresh_pending{};
    bool ui_self_test_scheduled{};
    bool ui_self_test_failed{};
    guint pulse_id{};
    guint database_timer_id{};
    std::string logs;
};
AppState state;
GKeyFile* preferences=nullptr;
std::string preference_path;
std::string pref(const char* key,const char* fallback){GError* e=nullptr;gchar* v=preferences?g_key_file_get_string(preferences,"General",key,&e):nullptr;if(e)g_error_free(e);if(!v)return fallback;std::string out=v;g_free(v);return out;}
void persist_preferences() {
    if(!preferences) return;
    gsize length=0;
    gchar* data=g_key_file_to_data(preferences,&length,nullptr);
    gchar* directory=g_path_get_dirname(preference_path.c_str());
    g_mkdir_with_parents(directory,0700);
    g_file_set_contents(preference_path.c_str(),data,static_cast<gssize>(length),nullptr);
    g_free(directory);
    g_free(data);
}
void save_pref(const char* key,const char* value) {
    if(!preferences) return;
    g_key_file_set_string(preferences,"General",key,value);
    persist_preferences();
}
void migrate_legacy_gsettings() {
    if(!preferences) return;
    GSettingsSchemaSource* source=g_settings_schema_source_get_default();
    if(!source) return;
    GSettingsSchema* schema=g_settings_schema_source_lookup(source,"com.parchlinux.driver-manager",TRUE);
    if(!schema) return;
    GSettings* settings=g_settings_new_full(schema,nullptr,nullptr);
    bool changed=false;
    const auto import_string=[&](const char* old_key,const char* new_key) {
        if(g_key_file_has_key(preferences,"General",new_key,nullptr)) return;
        GVariant* value=g_settings_get_user_value(settings,old_key);
        if(!value) return;
        g_key_file_set_string(preferences,"General",new_key,g_variant_get_string(value,nullptr));
        g_variant_unref(value);
        changed=true;
    };
    import_string("theme","theme");
    import_string("language","language");
    const auto import_integer=[&](const char* old_key,const char* new_key) {
        if(g_key_file_has_key(preferences,"Window",new_key,nullptr)) return;
        GVariant* value=g_settings_get_user_value(settings,old_key);
        if(!value) return;
        g_key_file_set_integer(preferences,"Window",new_key,g_variant_get_int32(value));
        g_variant_unref(value);
        changed=true;
    };
    import_integer("window-width","width");
    import_integer("window-height","height");
    if(!g_key_file_has_key(preferences,"Window","maximized",nullptr)) {
        GVariant* value=g_settings_get_user_value(settings,"window-maximized");
        if(value) {
            g_key_file_set_boolean(preferences,"Window","maximized",g_variant_get_boolean(value));
            g_variant_unref(value);
            changed=true;
        }
    }
    if(changed) persist_preferences();
    g_object_unref(settings);
    g_settings_schema_unref(schema);
}
void apply_theme(){const auto theme=pref("theme","auto");auto* manager=adw_style_manager_get_default();adw_style_manager_set_color_scheme(manager,theme=="dark"?ADW_COLOR_SCHEME_FORCE_DARK:theme=="light"?ADW_COLOR_SCHEME_FORCE_LIGHT:ADW_COLOR_SCHEME_DEFAULT);}
void align_label_to_start(GtkWidget* widget){gtk_label_set_xalign(GTK_LABEL(widget),gtk_widget_get_direction(widget)==GTK_TEXT_DIR_RTL?1.0f:0.0f);}
const char* resolve_icon_name(const char* requested,const char* fallback="image-missing-symbolic") {
    GdkDisplay* display=gdk_display_get_default();
    if(!display) return nullptr;
    GtkIconTheme* theme=gtk_icon_theme_get_for_display(display);
    if(requested && gtk_icon_theme_has_icon(theme,requested)) return requested;
    const char* semantic_fallback=nullptr;
    if(requested && g_str_equal(requested,"preferences-system-bluetooth-symbolic")) semantic_fallback="bluetooth-symbolic";
    else if(requested && g_str_equal(requested,"emblem-ok-symbolic")) semantic_fallback="changes-allow-symbolic";
    else if(requested && g_str_equal(requested,"applications-system-symbolic")) semantic_fallback="preferences-system-symbolic";
    else if(requested && g_str_equal(requested,"software-update-available-symbolic")) semantic_fallback="view-refresh-symbolic";
    else if(requested && g_str_equal(requested,"computer-symbolic")) semantic_fallback="applications-system-symbolic";
    if(semantic_fallback && gtk_icon_theme_has_icon(theme,semantic_fallback)) return semantic_fallback;
    if(requested) g_warning("Parch Driver Manager: icon '%s' is not present in the active icon theme",requested);
    if(fallback && gtk_icon_theme_has_icon(theme,fallback)) return fallback;
    if(gtk_icon_theme_has_icon(theme,"image-missing-symbolic")) return "image-missing-symbolic";
    if(gtk_icon_theme_has_icon(theme,"image-missing")) return "image-missing";
    return nullptr;
}
GtkWidget* themed_icon(const char* requested,const char* fallback="image-missing-symbolic") {
    return gtk_image_new_from_icon_name(resolve_icon_name(requested,fallback));
}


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
JsonArray* array_member(JsonObject* object,const char* key) {
    if(!object || !json_object_has_member(object,key)) return nullptr;
    JsonNode* node=json_object_get_member(object,key);
    return node && JSON_NODE_HOLDS_ARRAY(node) ? json_node_get_array(node) : nullptr;
}
JsonObject* object_member(JsonObject* object,const char* key) {
    if(!object || !json_object_has_member(object,key)) return nullptr;
    JsonNode* node=json_object_get_member(object,key);
    return node && JSON_NODE_HOLDS_OBJECT(node) ? json_node_get_object(node) : nullptr;
}
std::string json_quote(const std::string& value) {
    std::ostringstream out;
    out << '"';
    constexpr char hex[] = "0123456789abcdef";
    for (unsigned char ch : value) {
        switch (ch) {
            case '"': out << "\\\""; break;
            case '\\': out << "\\\\"; break;
            case '\b': out << "\\b"; break;
            case '\f': out << "\\f"; break;
            case '\n': out << "\\n"; break;
            case '\r': out << "\\r"; break;
            case '\t': out << "\\t"; break;
            default:
                if (ch < 0x20) out << "\\u00" << hex[ch >> 4] << hex[ch & 0x0f];
                else out << static_cast<char>(ch);
        }
    }
    out << '"';
    return out.str();
}

std::string log_file_path() {
    return std::string(g_get_user_state_dir())+"/parch-driver-manager/operations.log";
}
void persist_logs() {
    const std::string path=log_file_path();
    gchar* directory=g_path_get_dirname(path.c_str());
    g_mkdir_with_parents(directory,0700);
    g_file_set_contents(path.c_str(),state.logs.c_str(),static_cast<gssize>(state.logs.size()),nullptr);
    g_free(directory);
}
void load_logs() {
    const std::string path=log_file_path();
    gchar* contents=nullptr;
    gsize length=0;
    if(g_file_get_contents(path.c_str(),&contents,&length,nullptr)) {
        gsize start=length>65536?length-65536:0;
        if(start>0) {
            while(start<length && contents[start]!='\n') ++start;
            if(start<length) ++start;
        }
        state.logs.assign(contents+start,length-start);
        g_free(contents);
    }
}
void log_line(const std::string& text) {
    GDateTime* now=g_date_time_new_now_local();gchar* stamp=g_date_time_format(now,"[%H:%M:%S] ");g_date_time_unref(now);state.logs+=(stamp?stamp:"")+text+"\n";if(state.logs.size()>65536){auto pos=state.logs.find('\n',state.logs.size()-32768);if(pos!=std::string::npos)state.logs.erase(0,pos+1);}
    persist_logs();
    if(!state.log_buffer){g_free(stamp);return;} GtkTextIter end;gtk_text_buffer_get_end_iter(state.log_buffer,&end);
    gtk_text_buffer_insert(state.log_buffer,&end,stamp?stamp:"",-1);gtk_text_buffer_insert(state.log_buffer,&end,text.c_str(),-1);gtk_text_buffer_insert(state.log_buffer,&end,"\n",1);g_free(stamp);
}
void toast(const std::string& text) {
    if(!state.split) return;
    GtkWidget* parent=gtk_widget_get_parent(GTK_WIDGET(state.split));
    if(!parent || !ADW_IS_TOAST_OVERLAY(parent)) return;
    adw_toast_overlay_add_toast(ADW_TOAST_OVERLAY(parent),adw_toast_new(text.c_str()));
}
void update_queue_controls() {
    const guint queued=static_cast<guint>(state.package_queue.size());
    const guint visible_operations=state.active_operations+queued;
    if(state.progress) {
        gtk_widget_set_visible(GTK_WIDGET(state.progress),visible_operations>0);
        const std::string label=std::to_string(visible_operations)+" "+(visible_operations==1?_("operation running"):_("operations running"));
        gtk_widget_set_tooltip_text(GTK_WIDGET(state.progress),label.c_str());
    }
    if(state.cancel_queue_button) {
        gtk_widget_set_visible(state.cancel_queue_button,queued>0);
        gtk_widget_set_sensitive(state.cancel_queue_button,queued>0);
        gtk_widget_set_tooltip_text(state.cancel_queue_button,queued?_("Cancel all queued package transactions"):"");
    }
}
void set_busy(bool started) {
    if(started) ++state.active_operations;
    else if(state.active_operations>0) --state.active_operations;
    const guint visible_operations=state.active_operations+static_cast<guint>(state.package_queue.size());
    const bool active=visible_operations>0;
    update_queue_controls();
    if(state.progress) gtk_progress_bar_set_show_text(state.progress,FALSE);
    if(active) {
        if(state.progress) gtk_progress_bar_pulse(state.progress);
        if(!state.pulse_id) state.pulse_id=g_timeout_add(120,+[](gpointer)->gboolean {
            if((state.active_operations+state.package_queue.size())==0 || !state.progress) { state.pulse_id=0; return G_SOURCE_REMOVE; }
            gtk_progress_bar_pulse(state.progress);
            return G_SOURCE_CONTINUE;
        },nullptr);
    } else if(state.pulse_id) {
        g_source_remove(state.pulse_id);
        state.pulse_id=0;
    }
}
void show_result(char* raw,const std::string& success_prefix) {
    JsonNode* node=parse_json(raw); if(!node||!JSON_NODE_HOLDS_OBJECT(node)){toast(_("Unable to read operation result"));if(node)json_node_unref(node);set_busy(false);return;}
    JsonObject* o=json_node_get_object(node);bool ok=json_object_get_boolean_member(o,"ok");std::string message=member(o,"message",_("Unknown result"));
    log_line((ok?"✓ ":"✗ ")+message);toast((ok?success_prefix:std::string(_("Operation failed: ")))+message);json_node_unref(node);set_busy(false);
}
void refresh_all();
void refresh_backups();
void update_databases_async(bool force) {
    if (state.database_update_running || !state.app) return;
    state.database_update_running = true;
    set_busy(true);
    g_application_hold(G_APPLICATION(state.app));
    std::thread([force]() {
        char* raw = pdm_database_update_json(force ? 1 : 0);
        struct UpdateResult { char* raw; bool force; };
        auto* result = new UpdateResult{raw,force};
        g_main_context_invoke(nullptr, +[](gpointer data) -> gboolean {
            auto* result = static_cast<UpdateResult*>(data);
            state.database_update_running = false;
            JsonNode* node = parse_json(result->raw);
            if (node && JSON_NODE_HOLDS_OBJECT(node)) {
                JsonObject* object = json_node_get_object(node);
                const bool ok = json_object_get_boolean_member(object, "ok");
                const bool updated = json_object_get_boolean_member(object, "updated");
                const std::string message = member(object, "message", _("Database update returned no details"));
                if (state.window && state.split) {
                    if (result->force || updated || !ok) {
                        toast((ok ? std::string(_("Database status: ")) : std::string(_("Database update warning: "))) + message);
                    }
                    if (updated && state.stack) refresh_all();
                }
            } else if (state.window && state.split) {
                toast(_("Unable to read the hardware database update result."));
            }
            if (node) json_node_unref(node);
            delete result;
            set_busy(false);
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        }, result);
    }).detach();
}
void run_async(std::function<char*()> work,const std::string& prefix,bool refresh,bool package_transaction=false){
    if(package_transaction && state.package_transaction_running) {
        if(state.package_queue.size()>=32) {
            toast(_("The package operation queue is full. Wait for a queued task to finish."));
            return;
        }
        state.package_queue.push_back(PackageTask{std::move(work),prefix,refresh});
        update_queue_controls();
        toast(_("Package transaction queued. It will start after the current transaction."));
        return;
    }
    if(package_transaction) state.package_transaction_running=true;
    set_busy(true);
    g_application_hold(G_APPLICATION(state.app));
    std::thread([work=std::move(work),prefix,refresh,package_transaction]() {
        char* raw=nullptr;
        try { raw=work(); }
        catch(const std::exception& error) { const std::string message=std::string("{\"ok\":false,\"message\":")+json_quote(error.what())+"}"; raw=g_strdup(message.c_str()); }
        catch(...) { raw=g_strdup("{\"ok\":false,\"message\":\"Unknown background operation failure\"}"); }
        struct Result { char* raw; std::string prefix; bool refresh; bool package_transaction; };
        auto* data=new Result{raw,prefix,refresh,package_transaction};
        g_main_context_invoke(nullptr,+[](gpointer ptr)->gboolean {
            auto* result=static_cast<Result*>(ptr);
            if(result->package_transaction) state.package_transaction_running=false;
            show_result(result->raw,result->prefix);
            if(result->refresh) refresh_all();
            else if(state.backup_list) refresh_backups();
            if(result->package_transaction && !state.package_queue.empty()) {
                PackageTask next=std::move(state.package_queue.front());
                state.package_queue.pop_front();
                run_async(std::move(next.work),next.prefix,next.refresh,true);
            }
            delete result;
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        },data);
    }).detach();
}
void run_profile(const char* action,guint id,const std::string& token) {
    log_line(std::string(_("Running "))+action+"...");
    std::string op=action;
    run_async([op,id,token](){return pdm_operation_commit_json(op.c_str(),id,token.c_str());},op=="install"?_("Installed: "):_("Completed: "),true,true);
}
void connect_cancel_on_close(GtkWidget* dialog);

void confirm_action(GtkWindow* parent,const char* title,const char* body,const char* action,guint id) {
    (void)parent;
    if(state.operation_planning) { toast(_("A package plan is already being prepared. Other parts of the application remain available.")); return; }
    state.operation_planning=true;
    g_application_hold(G_APPLICATION(state.app));
    const std::string op=action;
    const std::string dialog_title=title;
    const std::string dialog_body=body;
    std::thread([op,dialog_title,dialog_body,id]() {
        char* raw=pdm_operation_plan_json(op.c_str(),id);
        struct PlanResult { char* raw; std::string action,title,body; guint id; };
        auto* result=new PlanResult{raw,op,dialog_title,dialog_body,id};
        g_main_context_invoke(nullptr,+[](gpointer data)->gboolean {
            auto* result=static_cast<PlanResult*>(data);
            JsonNode* node=parse_json(result->raw);
            if(!state.window || !node || !JSON_NODE_HOLDS_OBJECT(node)) {
                state.operation_planning=false;
                if(state.window && state.split) toast(_("Unable to prepare a safe package transaction."));
                if(node) json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            JsonObject* object=json_node_get_object(node);
            const bool ok=json_object_get_boolean_member(object,"ok");
            const std::string message=member(object,"message",_("The package manager did not return a transaction plan."));
            const std::string token=member(object,"token","");
            if(!ok || token.empty()) {
                state.operation_planning=false;
                toast(std::string(_("Cannot continue: "))+message);
                json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            std::string details;
            if(result->action=="install") details=_("The following packages will be installed:");
            else if(result->action=="remove") details=_("Only unshared packages will be removed. Dependencies and packages used by other installed profiles will be kept:");
            else if(result->action=="disable") details=_("The kernel module will be unloaded and blacklisted. A reboot may be required.");
            else details=_("The managed blacklist entry will be removed and the kernel module will be loaded.");
            if(json_object_has_member(object,"packages")) {
                JsonArray* packages=array_member(object,"packages");
                for(guint index=0;packages && index<json_array_get_length(packages);++index) {
                    const char* package=json_array_get_string_element(packages,index);
                    if(package) details+="\n• "+std::string(package);
                }
            }
            GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",result->title.c_str());
            gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s\n\n%s",result->body.c_str(),details.c_str());
            gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Continue"),GTK_RESPONSE_ACCEPT,nullptr);
            struct Payload { std::string action,token; guint id; };
            auto* payload=new Payload{result->action,token,result->id};
            g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data){
                auto* payload=static_cast<Payload*>(data);
                state.operation_planning=false;
                if(response==GTK_RESPONSE_ACCEPT) run_profile(payload->action.c_str(),payload->id,payload->token);
                delete payload;
                gtk_window_destroy(GTK_WINDOW(dialog));
            }),payload);
            connect_cancel_on_close(dialog);gtk_window_present(GTK_WINDOW(dialog));
            json_node_unref(node);
            delete result;
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        },result);
    }).detach();
}
void run_package_install(const std::string& package,const std::string& token) {
    run_async([package,token](){return pdm_package_commit_json(package.c_str(),token.c_str());},_("Installed: "),true,true);
}
void confirm_package_action(const std::string& package) {
    if(!state.window) return;
    if(state.operation_planning) { toast(_("A package plan is already being prepared. Other parts of the application remain available.")); return; }
    state.operation_planning=true;
    g_application_hold(G_APPLICATION(state.app));
    std::thread([package]() {
        char* raw=pdm_package_plan_json(package.c_str());
        struct PackagePlanResult { char* raw; std::string package; };
        auto* result=new PackagePlanResult{raw,package};
        g_main_context_invoke(nullptr,+[](gpointer data)->gboolean {
            auto* result=static_cast<PackagePlanResult*>(data);
            JsonNode* node=parse_json(result->raw);
            if(!state.window || !node || !JSON_NODE_HOLDS_OBJECT(node)) {
                state.operation_planning=false;
                if(state.window && state.split) toast(_("Unable to prepare a safe package transaction."));
                if(node) json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            JsonObject* object=json_node_get_object(node);
            const bool ok=json_object_get_boolean_member(object,"ok");
            const std::string message=member(object,"message",_("The package manager did not return a transaction plan."));
            const std::string token=member(object,"token","");
            if(!ok || token.empty()) {
                state.operation_planning=false;
                toast(std::string(_("Cannot continue: "))+message);
                json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            std::string details=std::string(_("The following packages will be installed:"));
            JsonArray* packages=array_member(object,"packages");
            for(guint index=0;packages && index<json_array_get_length(packages);++index) {
                const char* package=json_array_get_string_element(packages,index);
                if(package) details+="\n• "+std::string(package);
            }
            GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",_("Install package?"));
            gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s\n\n%s",result->package.c_str(),details.c_str());
            gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Install"),GTK_RESPONSE_ACCEPT,nullptr);
            struct Payload { std::string package,token; };
            auto* payload=new Payload{result->package,token};
            g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data) {
                auto* payload=static_cast<Payload*>(data);
                state.operation_planning=false;
                if(response==GTK_RESPONSE_ACCEPT) run_package_install(payload->package,payload->token);
                delete payload;
                gtk_window_destroy(GTK_WINDOW(dialog));
            }),payload);
            connect_cancel_on_close(dialog);gtk_window_present(GTK_WINDOW(dialog));
            json_node_unref(node);
            delete result;
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        },result);
    }).detach();
}

void show_device_details_async(std::string device_name,std::string modalias) {
    if(modalias.empty() || !state.window) return;
    g_application_hold(G_APPLICATION(state.app));
    std::thread([device_name=std::move(device_name),modalias=std::move(modalias)]() {
        char* raw=pdm_device_details_json(modalias.c_str());
        struct DetailsResult { char* raw; std::string name,modalias; };
        auto* result=new DetailsResult{raw,device_name,modalias};
        g_main_context_invoke(nullptr,+[](gpointer data)->gboolean {
            auto* result=static_cast<DetailsResult*>(data);
            JsonNode* node=parse_json(result->raw);
            if(!state.window || !node || !JSON_NODE_HOLDS_OBJECT(node)) {
                if(state.window && state.split) toast(_("Unable to read device details."));
                if(node) json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            JsonObject* object=json_node_get_object(node);
            const bool ok=json_object_get_boolean_member(object,"ok");
            std::string details=std::string(_("Hardware alias: ")) + result->modalias;
            std::vector<std::string> firmware_packages;
            details+="\n"+std::string(_("Running kernel: ")) + member(object,"kernel");
            details+="\n\n"+member(object,"message",_("No additional driver information is available."));
            JsonArray* candidates=array_member(object,"candidates");
            if(candidates) for(guint index=0;index<json_array_get_length(candidates);++index) {
                JsonObject* candidate=json_array_get_object_element(candidates,index);
                details+="\n\n"+std::string(_("Kernel module: ")) + member(candidate,"module");
                details+="\n"+std::string(_("Status: ")) + (member(candidate,"loaded","false")=="true"?_("Loaded"):_("Not loaded"));
                const std::string module_file=member(candidate,"module_file","");
                if(!module_file.empty()) details+="\n"+std::string(_("Module file: ")) + module_file;
                const std::string package=member(candidate,"package","");
                if(!package.empty()) details+="\n"+std::string(_("Package: ")) + package;
                JsonArray* firmware=array_member(candidate,"firmware");
                if(firmware && json_array_get_length(firmware)>0) {
                    details+="\n"+std::string(_("Firmware files:"));
                    for(guint item=0;item<json_array_get_length(firmware);++item) {
                        JsonObject* file=json_array_get_object_element(firmware,item);
                        details+="\n  • "+member(file,"file");
                        details+=member(file,"available","false")=="true"?std::string(" (")+_("Available")+")":std::string(" (")+_("Missing")+")";
                        const std::string firmware_package=member(file,"package","");
                        if(!firmware_package.empty()) details+=" • "+firmware_package;
                        JsonArray* package_candidates=array_member(file,"package_candidates");
                        if(package_candidates && json_array_get_length(package_candidates)>0) {
                            details+="\n"+std::string(_("Available firmware packages:"));
                            for(guint candidate=0;candidate<json_array_get_length(package_candidates);++candidate) {
                                const char* package=json_array_get_string_element(package_candidates,candidate);
                                if(package) {
                                    details+="\n  • "+std::string(package);
                                    if(std::find(firmware_packages.begin(),firmware_packages.end(),package)==firmware_packages.end()) firmware_packages.emplace_back(package);
                                }
                            }
                        } else if(member(file,"available","false")!="true") {
                            details+="\n"+std::string(_("No package suggestion was found. Sync pacman file lists on the Databases page, then refresh device details."));
                        }
                    }
                }
            }
            if(!ok) details+="\n\n"+std::string(_("The device alias could not be resolved by the running kernel."));
            GtkWidget* dialog=gtk_dialog_new();
            gtk_window_set_title(GTK_WINDOW(dialog),result->name.c_str());
            gtk_window_set_transient_for(GTK_WINDOW(dialog),GTK_WINDOW(state.window));
            gtk_window_set_modal(GTK_WINDOW(dialog),TRUE);
            gtk_window_set_default_size(GTK_WINDOW(dialog),520,420);
            GtkWidget* scroll=gtk_scrolled_window_new();
            gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(scroll),GTK_POLICY_AUTOMATIC,GTK_POLICY_AUTOMATIC);
            gtk_widget_set_vexpand(scroll,TRUE);
            gtk_widget_set_hexpand(scroll,TRUE);
            gtk_widget_set_size_request(scroll,280,220);
            gtk_widget_set_margin_top(scroll,12);
            gtk_widget_set_margin_bottom(scroll,12);
            gtk_widget_set_margin_start(scroll,12);
            gtk_widget_set_margin_end(scroll,12);
            GtkWidget* view=gtk_text_view_new();
            gtk_text_view_set_editable(GTK_TEXT_VIEW(view),FALSE);
            gtk_text_view_set_cursor_visible(GTK_TEXT_VIEW(view),FALSE);
            gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(view),GTK_WRAP_WORD_CHAR);
            gtk_text_view_set_top_margin(GTK_TEXT_VIEW(view),8);
            gtk_text_view_set_bottom_margin(GTK_TEXT_VIEW(view),8);
            gtk_text_view_set_left_margin(GTK_TEXT_VIEW(view),8);
            gtk_text_view_set_right_margin(GTK_TEXT_VIEW(view),8);
            gtk_text_buffer_set_text(gtk_text_view_get_buffer(GTK_TEXT_VIEW(view)),details.c_str(),-1);
            gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll),view);
            GtkWidget* content=gtk_dialog_get_content_area(GTK_DIALOG(dialog));
            gtk_box_append(GTK_BOX(content),scroll);
            if(!firmware_packages.empty()) {
                GtkWidget* actions=gtk_flow_box_new();
                gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(actions),GTK_SELECTION_NONE);
                gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(actions),1);
                gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(actions),2);
                gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(actions),8);
                gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(actions),8);
                gtk_widget_set_margin_start(actions,12);
                gtk_widget_set_margin_end(actions,12);
                gtk_widget_set_margin_bottom(actions,12);
                for(const auto& package:firmware_packages) {
                    GtkWidget* install=gtk_button_new_with_label((std::string(_("Install firmware package: "))+package).c_str());
                    gtk_widget_add_css_class(install,"suggested-action");
                    auto* package_data=new std::string(package);
                    g_signal_connect_data(install,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){confirm_package_action(*static_cast<std::string*>(data));}),package_data,+[](gpointer data,GClosure*){delete static_cast<std::string*>(data);},G_CONNECT_DEFAULT);
                    gtk_flow_box_append(GTK_FLOW_BOX(actions),install);
                }
                gtk_box_append(GTK_BOX(content),actions);
            }
            gtk_dialog_add_button(GTK_DIALOG(dialog),_("Close"),GTK_RESPONSE_CLOSE);
            g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int,gpointer){gtk_window_destroy(GTK_WINDOW(dialog));}),nullptr);
            gtk_window_present(GTK_WINDOW(dialog));
            json_node_unref(node);
            delete result;
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        },result);
    }).detach();
}
void connect_cancel_on_close(GtkWidget* dialog) {
    g_signal_connect(dialog,"close-request",G_CALLBACK(+[](GtkWindow* window,gpointer)->gboolean {
        gtk_dialog_response(GTK_DIALOG(window),GTK_RESPONSE_CANCEL);
        return TRUE;
    }),nullptr);
}

void confirm_profile_service_action(const Profile& profile,bool enable) {
    if(!state.window) return;
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",enable?_("Enable profile services?"):_("Disable profile services?"));
    const char* warning=enable?_("Related services will be enabled and started."):
        profile.category=="Network"?_("Related network services will be stopped and disabled. Network connectivity may be interrupted."):
        profile.category=="Audio"?_("Related audio services will be stopped and disabled. Audio playback may be interrupted."):
        _("The related Bluetooth service will be stopped and disabled.");
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",warning);
    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,enable?_("Enable services"):_("Disable services"),GTK_RESPONSE_ACCEPT,nullptr);
    struct Payload { guint id; std::string action; };
    auto* payload=new Payload{profile.id,enable?"enable":"disable"};
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data) {
        auto* payload=static_cast<Payload*>(data);
        if(response==GTK_RESPONSE_ACCEPT) {
            const guint id=payload->id;
            const auto action=payload->action;
            run_async([id,action](){return pdm_profile_service_action_json(id,action.c_str());},action=="enable"?_("Services enabled: "):_("Services disabled: "),true,true);
        }
        delete payload;
        gtk_window_destroy(GTK_WINDOW(dialog));
    }),payload);
    connect_cancel_on_close(dialog);
    gtk_window_present(GTK_WINDOW(dialog));
}

void confirm_file_database_sync() {
    if(!state.window) return;
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_QUESTION,GTK_BUTTONS_NONE,"%s",_("Sync pacman file databases?"));
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("Only repository file lists are downloaded. No packages will be installed, upgraded or removed."));
    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Sync file lists"),GTK_RESPONSE_ACCEPT,nullptr);
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer){
        if(response==GTK_RESPONSE_ACCEPT) {
            run_async([](){return pdm_file_database_sync_json();},_("Synchronized: "),true,true);
        }
        gtk_window_destroy(GTK_WINDOW(dialog));
    }),nullptr);
    connect_cancel_on_close(dialog);
    gtk_window_present(GTK_WINDOW(dialog));
}

void confirm_backup_restore(const std::string& path) {
    if(!state.window) return;
    if(state.operation_planning) {
        toast(_("Another package transaction is being prepared. Other parts of the application remain available."));
        return;
    }
    state.operation_planning=true;
    g_application_hold(G_APPLICATION(state.app));
    std::thread([path]() {
        char* raw=pdm_backup_plan_json(path.c_str());
        struct PlanResult { char* raw; std::string path; };
        auto* result=new PlanResult{raw,path};
        g_main_context_invoke(nullptr,+[](gpointer data)->gboolean {
            auto* result=static_cast<PlanResult*>(data);
            JsonNode* node=parse_json(result->raw);
            if(!state.window || !node || !JSON_NODE_HOLDS_OBJECT(node)) {
                state.operation_planning=false;
                if(state.window && state.split) toast(_("Unable to prepare a safe backup restore plan."));
                if(node) json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            JsonObject* object=json_node_get_object(node);
            const bool ok=json_object_get_boolean_member(object,"ok");
            const std::string message=member(object,"message",_("The package manager did not return a restore plan."));
            const std::string token=member(object,"token","");
            if(!ok || token.empty()) {
                state.operation_planning=false;
                toast(std::string(_("Cannot restore backup: "))+message);
                json_node_unref(node);
                delete result;
                g_application_release(G_APPLICATION(state.app));
                return G_SOURCE_REMOVE;
            }
            std::string packages_text;
            JsonArray* packages=array_member(object,"packages");
            for(guint index=0;packages && index<json_array_get_length(packages);++index) {
                const char* package=json_array_get_string_element(packages,index);
                if(package) packages_text+="• "+std::string(package)+"\n";
            }
            GtkWidget* dialog=gtk_dialog_new();
            gtk_window_set_title(GTK_WINDOW(dialog),_("Review backup restore"));
            gtk_window_set_transient_for(GTK_WINDOW(dialog),GTK_WINDOW(state.window));
            gtk_window_set_modal(GTK_WINDOW(dialog),TRUE);
            gtk_window_set_default_size(GTK_WINDOW(dialog),560,480);
            GtkWidget* content=gtk_dialog_get_content_area(GTK_DIALOG(dialog));
            const bool has_packages=packages && json_array_get_length(packages)>0;
            const bool legacy=json_object_get_boolean_member(object,"legacy");
            const std::string restore_summary=has_packages?_("The following packages and dependencies will be installed. No packages will be removed."):_("All driver packages from this backup are already installed. No system changes are needed.");
            const std::string summary_text=(legacy?std::string(_("This is a legacy Python backup without a checksum manifest. Package names and repository availability were checked, but original file integrity cannot be verified."))+"\n\n":"")+restore_summary;
            GtkWidget* summary=gtk_label_new(summary_text.c_str());
            gtk_label_set_wrap(GTK_LABEL(summary),TRUE);
            gtk_label_set_xalign(GTK_LABEL(summary),0.0f);
            gtk_widget_set_margin_top(summary,12);
            gtk_widget_set_margin_start(summary,12);
            gtk_widget_set_margin_end(summary,12);
            gtk_box_append(GTK_BOX(content),summary);
            GtkWidget* scroll=gtk_scrolled_window_new();
            gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(scroll),GTK_POLICY_AUTOMATIC,GTK_POLICY_AUTOMATIC);
            gtk_widget_set_vexpand(scroll,TRUE);
            gtk_widget_set_size_request(scroll,320,260);
            gtk_widget_set_margin_top(scroll,12);
            gtk_widget_set_margin_bottom(scroll,12);
            gtk_widget_set_margin_start(scroll,12);
            gtk_widget_set_margin_end(scroll,12);
            GtkWidget* view=gtk_text_view_new();
            gtk_text_view_set_editable(GTK_TEXT_VIEW(view),FALSE);
            gtk_text_view_set_cursor_visible(GTK_TEXT_VIEW(view),FALSE);
            gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(view),GTK_WRAP_WORD_CHAR);
            gtk_text_buffer_set_text(gtk_text_view_get_buffer(GTK_TEXT_VIEW(view)),packages_text.c_str(),-1);
            gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll),view);
            gtk_box_append(GTK_BOX(content),scroll);
            gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Restore"),GTK_RESPONSE_ACCEPT,nullptr);
            struct Payload { std::string path,token; };
            auto* payload=new Payload{result->path,token};
            g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data) {
                auto* payload=static_cast<Payload*>(data);
                state.operation_planning=false;
                if(response==GTK_RESPONSE_ACCEPT) {
                    const auto path=payload->path;
                    const auto token=payload->token;
                    run_async([path,token](){return pdm_backup_restore_commit_json(path.c_str(),token.c_str());},_("Restored: "),true,true);
                }
                delete payload;
                gtk_window_destroy(GTK_WINDOW(dialog));
            }),payload);
            connect_cancel_on_close(dialog);
            gtk_window_present(GTK_WINDOW(dialog));
            json_node_unref(node);
            delete result;
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        },result);
    }).detach();
}
void confirm_backup(const char* action,const std::string& path) {
    const bool restore=std::string(action)=="restore";
    if(restore) {
        confirm_backup_restore(path);
        return;
    }
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",_("Delete this backup?"));
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("This backup folder will be permanently deleted."));
    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Delete"),GTK_RESPONSE_ACCEPT,nullptr);
    auto* payload=new std::string(path);
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data) {
        auto* path=static_cast<std::string*>(data);
        if(response==GTK_RESPONSE_ACCEPT) {
            const auto selected=*path;
            run_async([selected](){return pdm_backup_action_json("delete",selected.c_str());},_("Deleted: "),false,true);
        }
        delete path;
        gtk_window_destroy(GTK_WINDOW(dialog));
    }),payload);
    connect_cancel_on_close(dialog);
    gtk_window_present(GTK_WINDOW(dialog));
}
GtkWidget* page_shell() {
    GtkWidget* scroll=gtk_scrolled_window_new();gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(scroll),GTK_POLICY_NEVER,GTK_POLICY_AUTOMATIC);
    GtkWidget* clamp=adw_clamp_new();adw_clamp_set_maximum_size(ADW_CLAMP(clamp),840);gtk_widget_set_margin_top(clamp,16);gtk_widget_set_margin_bottom(clamp,16);gtk_widget_set_margin_start(clamp,12);gtk_widget_set_margin_end(clamp,12);gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll),clamp);
    GtkWidget* box=gtk_box_new(GTK_ORIENTATION_VERTICAL,20);gtk_widget_set_vexpand(box,FALSE);adw_clamp_set_child(ADW_CLAMP(clamp),box);g_object_set_data(G_OBJECT(scroll),"page-box",box);return scroll;
}
GtkWidget* device_status_row(const std::string& title,const std::string& subtitle,bool ok=true,const std::string& modalias={}) {
    GtkWidget* row=adw_action_row_new();adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),title.c_str());adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
    GtkWidget* icon=themed_icon(ok?"emblem-ok-symbolic":"dialog-warning-symbolic");gtk_widget_add_css_class(icon,ok?"success-icon":"warning-icon");adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);
    if(!modalias.empty()){GtkWidget* details=gtk_button_new_with_label(_("Details"));gtk_widget_add_css_class(details,"flat");struct DetailsPayload{std::string name,modalias;};auto* payload=new DetailsPayload{title,modalias};g_signal_connect_data(details,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* payload=static_cast<DetailsPayload*>(data);show_device_details_async(payload->name,payload->modalias);}),payload,+[](gpointer data,GClosure*){delete static_cast<DetailsPayload*>(data);},G_CONNECT_DEFAULT);adw_action_row_add_suffix(ADW_ACTION_ROW(row),details);}
    return row;
}
void add_status_row(GtkWidget* group,const std::string& title,const std::string& subtitle,bool ok=true,const std::string& modalias={}) {
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),device_status_row(title,subtitle,ok,modalias));
}

void add_info_row(GtkWidget* group,const char* title,const std::string& value) {
    GtkWidget* row=adw_action_row_new();
    if(title && *title) adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),title);
    adw_action_row_set_subtitle(ADW_ACTION_ROW(row),value.c_str());
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),row);
}
std::vector<Profile> load_profiles_from(JsonArray* arr) {
    std::vector<Profile> out;if(!arr)return out;
    for(guint i=0;i<json_array_get_length(arr);++i){JsonObject* o=json_array_get_object_element(arr,i);Profile p;p.id=static_cast<guint>(json_object_get_int_member(o,"id"));p.removable_count=static_cast<guint>(json_object_get_int_member(o,"removable_count"));p.installed_count=static_cast<guint>(json_object_get_int_member(o,"installed_count"));p.any_installed=json_object_get_boolean_member(o,"any_installed");p.service_managed=json_object_get_boolean_member(o,"service_managed");p.service_active=json_object_get_boolean_member(o,"service_active");p.category=member(o,"category");p.name=member(o,"name");p.description=member(o,"description");p.module=member(o,"module","");p.source=member(o,"source","official");p.aur_package=member(o,"aur_package","");p.installed=json_object_get_boolean_member(o,"installed");p.module_disabled=json_object_get_boolean_member(o,"module_disabled");if(json_object_has_member(o,"packages")){JsonArray* a=array_member(o,"packages");for(guint j=0;j<json_array_get_length(a);++j){if(j)p.packages+=" ";p.packages+=json_array_get_string_element(a,j);}}out.push_back(std::move(p));}return out;
}
bool device_has_category(JsonObject* device,const std::string& category) {
    if(member(device,"category","")==category) return true;
    if(!device || !json_object_has_member(device,"categories")) return false;
    JsonArray* categories=array_member(device,"categories");
    if(!categories) return false;
    for(guint index=0;index<json_array_get_length(categories);++index) {
        const char* value=json_array_get_string_element(categories,index);
        if(value && category==value) return true;
    }
    return false;
}
void profile_page(const char* category,const char* title,const char* description,JsonObject* root) {
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    guint device_count=0;
    if(root){
        JsonArray* devices=array_member(root,"devices");
        GtkWidget* hw=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(hw),_("Detected Hardware"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(hw),description);
        if(devices)for(guint i=0;i<json_array_get_length(devices);++i){
            JsonObject* d=json_array_get_object_element(devices,i);
            if(!device_has_category(d,category))continue;
            ++device_count;
            const std::string driver=member(d,"driver",_("None"));
            std::string subtitle=std::string(_("Driver in use: "))+driver;
            if(category==std::string("Bluetooth")){
                if(member(d,"service_active","")=="false")subtitle+=std::string(" • ")+_("No Bluetooth service running");
                if(member(d,"rfkill_status","")=="soft-blocked")subtitle+=std::string(" • ")+_("Bluetooth is soft-blocked");
                if(member(d,"rfkill_status","")=="hard-blocked")subtitle+=std::string(" • ")+_("Bluetooth is hard-blocked");
            }
            const bool active=driver!="None";
            add_status_row(hw,member(d,"name"),subtitle,active,member(d,"modalias",""));
        }
        if(device_count)gtk_box_append(GTK_BOX(box),hw);
        else{
            GtkWidget* status=adw_status_page_new();
            const char* status_title=category==std::string("GPU")?_("No GPU detected"):category==std::string("Network")?_("No Network devices detected"):category==std::string("Audio")?_("No Audio devices detected"):_("No Bluetooth devices detected");
            const char* icon=category==std::string("GPU")?"computer-symbolic":category==std::string("Network")?"network-wireless-symbolic":category==std::string("Audio")?"audio-card-symbolic":"preferences-system-bluetooth-symbolic";
            adw_status_page_set_title(ADW_STATUS_PAGE(status),status_title);
            adw_status_page_set_icon_name(ADW_STATUS_PAGE(status),resolve_icon_name(icon));
            gtk_box_append(GTK_BOX(box),status);
        }
    }
    const auto count=std::count_if(state.profiles.begin(),state.profiles.end(),[&](const Profile& p){return p.category==category;});
    if(!count){
        GtkWidget* status=adw_status_page_new();
        adw_status_page_set_title(ADW_STATUS_PAGE(status),_("No profiles available"));
        adw_status_page_set_description(ADW_STATUS_PAGE(status),_("No driver profiles were found for this category."));
        adw_status_page_set_icon_name(ADW_STATUS_PAGE(status),resolve_icon_name("dialog-information-symbolic"));
        gtk_box_append(GTK_BOX(box),status);
    }else{
        GtkWidget* search=gtk_search_entry_new();
        gtk_search_entry_set_placeholder_text(GTK_SEARCH_ENTRY(search),_("Search driver profiles or package names"));
        gtk_widget_set_hexpand(search,TRUE);
        gtk_box_append(GTK_BOX(box),search);
        GtkWidget* group=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),_("Available Drivers"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(group),_("Manage driver packages for this hardware category"));
        GtkWidget* list=gtk_list_box_new();
        GtkWidget* profile_placeholder=gtk_label_new(_("No matching driver profiles"));
        gtk_widget_set_margin_top(profile_placeholder,18);
        gtk_widget_set_margin_bottom(profile_placeholder,18);
        gtk_list_box_set_placeholder(GTK_LIST_BOX(list),profile_placeholder);
        gtk_list_box_set_selection_mode(GTK_LIST_BOX(list),GTK_SELECTION_NONE);
        gtk_widget_add_css_class(list,"boxed-list");
        adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),list);
        for(const auto& profile:state.profiles){
            if(profile.category!=category)continue;
            GtkWidget* row=adw_action_row_new();
            adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),_(profile.name.c_str()));
            std::string subtitle=std::string(_(profile.description.c_str()))+(profile.installed?std::string(" • ")+_("Installed"):profile.any_installed?std::string(" • ")+_("Partially installed")+" ("+std::to_string(profile.installed_count)+")":"");
            if(profile.source=="aur-review") subtitle+=" • "+std::string(_("AUR • manual PKGBUILD review required"));
            adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
            const std::string search_text=profile.name+" "+profile.description+" "+profile.packages+" "+profile.module+" "+profile.aur_package;
            g_object_set_data_full(G_OBJECT(row),"search-text",g_strdup(search_text.c_str()),g_free);
            GtkWidget* actions=gtk_flow_box_new();
            gtk_widget_add_css_class(actions,"driver-actions");
            gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(actions),GTK_SELECTION_NONE);
            gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(actions),1);
            gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(actions),3);
            gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(actions),6);
            gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(actions),6);
            gtk_flow_box_set_homogeneous(GTK_FLOW_BOX(actions),FALSE);
            gtk_widget_set_halign(actions,GTK_ALIGN_END);
            gtk_widget_set_valign(actions,GTK_ALIGN_CENTER);
            if(profile.installed){
                GtkWidget* installed_icon=themed_icon("emblem-ok-symbolic");
                gtk_widget_add_css_class(installed_icon,"success-icon");
                gtk_widget_set_valign(installed_icon,GTK_ALIGN_CENTER);
                gtk_flow_box_append(GTK_FLOW_BOX(actions),installed_icon);
                if(!profile.module.empty()){
                    GtkWidget* toggle=gtk_button_new_with_label(profile.module_disabled?_("Enable"):_("Disable"));
                    gtk_widget_add_css_class(toggle,"pill");
                    g_signal_connect_data(toggle,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){auto* selected=static_cast<Profile*>(data);const bool disabled=selected->module_disabled;confirm_action(GTK_WINDOW(state.window),disabled?_("Enable kernel module?"):_("Disable kernel module?"),disabled?_("The module blacklist entry will be removed and the module loaded."):_("The module will be blacklisted and unloaded."),disabled?"enable":"disable",selected->id);}),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_flow_box_append(GTK_FLOW_BOX(actions),toggle);
                }
                if(profile.service_managed) {
                    GtkWidget* service=gtk_button_new_with_label(profile.service_active?_("Disable services"):_("Enable services"));
                    gtk_widget_add_css_class(service,"pill");
                    g_signal_connect_data(service,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                        auto* selected=static_cast<Profile*>(data);
                        confirm_profile_service_action(*selected,!selected->service_active);
                    }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_flow_box_append(GTK_FLOW_BOX(actions),service);
                }
                GtkWidget* remove=gtk_button_new_with_label(_("Remove"));
                gtk_widget_add_css_class(remove,"destructive-action");
                gtk_widget_add_css_class(remove,"pill");
                gtk_widget_set_sensitive(remove,profile.removable_count>0);
                if(profile.removable_count==0) gtk_widget_set_tooltip_text(remove,_("All packages are shared with other installed profiles."));
                g_signal_connect_data(remove,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                    auto* selected=static_cast<Profile*>(data);
                    const char* warning=selected->category=="Network"?_("This will stop related network services and remove the selected packages. Your network connection may be interrupted."):
                        selected->category=="Audio"?_("This will stop related audio services and remove the selected packages. Audio playback may be interrupted."):
                        selected->category=="Bluetooth"?_("This will stop the Bluetooth service and remove the selected packages."):
                        _("This will remove the selected driver packages.");
                    confirm_action(GTK_WINDOW(state.window),_("Remove driver?"),warning,"remove",selected->id);
                }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                gtk_flow_box_append(GTK_FLOW_BOX(actions),remove);
            }else{
                if(profile.any_installed){
                    GtkWidget* partial=themed_icon("dialog-warning-symbolic");
                    gtk_widget_add_css_class(partial,"warning-icon");
                    gtk_flow_box_append(GTK_FLOW_BOX(actions),partial);
                    if(profile.service_managed) {
                        GtkWidget* service=gtk_button_new_with_label(profile.service_active?_("Disable services"):_("Enable services"));
                        gtk_widget_add_css_class(service,"pill");
                        g_signal_connect_data(service,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                            auto* selected=static_cast<Profile*>(data);
                            confirm_profile_service_action(*selected,!selected->service_active);
                        }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                        gtk_flow_box_append(GTK_FLOW_BOX(actions),service);
                    }
                    GtkWidget* remove=gtk_button_new_with_label(_("Remove installed packages"));
                    gtk_widget_add_css_class(remove,"destructive-action");
                    gtk_widget_add_css_class(remove,"pill");
                    gtk_widget_set_sensitive(remove,profile.removable_count>0);
                    if(profile.removable_count==0) gtk_widget_set_tooltip_text(remove,_("All packages are shared with other installed profiles."));
                    g_signal_connect_data(remove,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                        auto* selected=static_cast<Profile*>(data);
                        const char* warning=selected->category=="Network"?_("This will stop related network services and remove the selected packages. Your network connection may be interrupted."):
                            selected->category=="Audio"?_("This will stop related audio services and remove the selected packages. Audio playback may be interrupted."):
                            selected->category=="Bluetooth"?_("This will stop the Bluetooth service and remove the selected packages."):
                            _("This will remove the selected driver packages.");
                        confirm_action(GTK_WINDOW(state.window),_("Remove driver?"),warning,"remove",selected->id);
                    }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_flow_box_append(GTK_FLOW_BOX(actions),remove);
                }
                if(profile.source=="aur-review"){
                    GtkWidget* review=gtk_button_new_with_label(_("Review AUR PKGBUILD"));
                gtk_widget_add_css_class(review,"pill");
                g_signal_connect_data(review,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                    auto* selected=static_cast<Profile*>(data);
                    if(selected->aur_package.empty() || !state.window) return;
                    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",_("Review community package source"));
                    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("This package is from the Arch User Repository. Inspect its PKGBUILD and source files before using it. Parch Driver Manager will not build or install AUR packages."));
                    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Open AUR page"),GTK_RESPONSE_ACCEPT,nullptr);
                    auto* package=new std::string(selected->aur_package);
                    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer data){
                        auto* package=static_cast<std::string*>(data);
                        if(response==GTK_RESPONSE_ACCEPT){
                            gchar* escaped=g_uri_escape_string(package->c_str(),nullptr,TRUE);
                            const std::string url=std::string("https://aur.archlinux.org/packages/")+(escaped?escaped:"");
                            GError* error=nullptr;
                            if(!g_app_info_launch_default_for_uri(url.c_str(),nullptr,&error)){
                                toast(error?error->message:_("Unable to open the AUR package page."));
                                if(error) g_error_free(error);
                            }
                            g_free(escaped);
                        }
                        delete package;
                        gtk_window_destroy(GTK_WINDOW(dialog));
                    }),package);
                    connect_cancel_on_close(dialog);
                    gtk_window_present(GTK_WINDOW(dialog));
                }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                    gtk_flow_box_append(GTK_FLOW_BOX(actions),review);
                }else{
                GtkWidget* install=gtk_button_new_with_label(_("Install"));
                gtk_widget_add_css_class(install,"suggested-action");
                gtk_widget_add_css_class(install,"pill");
                g_signal_connect_data(install,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){
                    auto* selected=static_cast<Profile*>(data);
                    const char* details=selected->category=="Network"?_("Required packages will be installed and their network services enabled. Network connectivity may be affected."):
                        selected->category=="Audio"?_("Required packages will be installed and PipeWire user services activated. Audio playback may restart."):
                        selected->category=="Bluetooth"?_("Required packages will be installed and bluetooth.service enabled."):
                        _("Required packages will be installed using the system package manager.");
                    confirm_action(GTK_WINDOW(state.window),_("Install driver?"),details,"install",selected->id);
                }),new Profile(profile),+[](gpointer data,GClosure*){delete static_cast<Profile*>(data);},G_CONNECT_DEFAULT);
                gtk_flow_box_append(GTK_FLOW_BOX(actions),install);
                }
            }
            adw_action_row_add_suffix(ADW_ACTION_ROW(row),actions);
            gtk_list_box_append(GTK_LIST_BOX(list),row);
        }
        g_signal_connect(search,"search-changed",G_CALLBACK(+[](GtkSearchEntry* entry,gpointer data){
            gtk_list_box_invalidate_filter(GTK_LIST_BOX(data));
        }),list);
        gtk_list_box_set_filter_func(GTK_LIST_BOX(list),+[](GtkListBoxRow* row,gpointer data)->gboolean {
            const char* query=gtk_editable_get_text(GTK_EDITABLE(data));
            if(!query || !*query) return TRUE;
            GtkWidget* child=gtk_list_box_row_get_child(row);
            const char* source=static_cast<const char*>(g_object_get_data(G_OBJECT(child),"search-text"));
            gchar* folded_query=g_utf8_casefold(query,-1);
            gchar* folded_source=g_utf8_casefold(source?source:"",-1);
            const gboolean match=folded_query && folded_source && g_strstr_len(folded_source,-1,folded_query)!=nullptr;
            g_free(folded_query);
            g_free(folded_source);
            return match;
        },search,nullptr);
        gtk_box_append(GTK_BOX(box),group);
    }
    gtk_stack_add_named(state.stack,scroll,title);
}
void all_devices_page(JsonObject* root) {
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    GtkWidget* search=gtk_search_entry_new();
    gtk_search_entry_set_placeholder_text(GTK_SEARCH_ENTRY(search),_("Search devices, IDs or drivers"));
    gtk_widget_set_hexpand(search,TRUE);
    gtk_box_append(GTK_BOX(box),search);
    GtkWidget* group=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),_("Complete Hardware Inventory"));
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(group),_("PCI and USB devices discovered from the host system."));
    GtkWidget* list=gtk_list_box_new();
    GtkWidget* device_placeholder=gtk_label_new(_("No matching hardware devices"));
    gtk_widget_set_margin_top(device_placeholder,18);
    gtk_widget_set_margin_bottom(device_placeholder,18);
    gtk_list_box_set_placeholder(GTK_LIST_BOX(list),device_placeholder);
    gtk_list_box_set_selection_mode(GTK_LIST_BOX(list),GTK_SELECTION_NONE);
    gtk_widget_add_css_class(list,"boxed-list");
    JsonArray* devices=root?array_member(root,"devices"):nullptr;
    guint count=0;
    if(devices) for(guint index=0;index<json_array_get_length(devices);++index) {
        JsonObject* device=json_array_get_object_element(devices,index);
        ++count;
        const std::string bus=member(device,"bus","Unknown");
        const std::string category=member(device,"category","Other");
        const std::string vendor=member(device,"vendor_id","");
        const std::string id=member(device,"device_id","");
        const std::string revision=member(device,"revision","");
        const std::string driver=member(device,"driver",_("None"));
        std::string subtitle=category+" • "+bus;
        if(!vendor.empty()&&!id.empty()) subtitle+=" • "+vendor+":"+id;
        if(!revision.empty()) subtitle += std::string(" • ") + _("Revision") + " " + revision;
        subtitle+=" • "+std::string(_("Driver: "))+driver;
        JsonArray* categories=array_member(device,"categories");
        for(guint item=0;categories && item<json_array_get_length(categories);++item) {
            const char* value=json_array_get_string_element(categories,item);
            if(value && category!=value) subtitle+=" • "+std::string(value);
        }
        JsonArray* interfaces=array_member(device,"interfaces");
        std::string detail_modalias=member(device,"modalias","");
        std::string interface_search;
        for(guint item=0;interfaces && item<json_array_get_length(interfaces);++item) {
            JsonObject* interface=json_array_get_object_element(interfaces,item);
            const std::string interface_name=member(interface,"name","");
            const std::string interface_class=member(interface,"class","");
            const std::string interface_driver=member(interface,"driver",_("None"));
            const std::string interface_modalias=member(interface,"modalias","");
            subtitle+=" • "+interface_name+" ["+interface_class+"] "+interface_driver;
            interface_search+=" "+interface_modalias;
            if(detail_modalias.empty() && !interface_modalias.empty()) detail_modalias=interface_modalias;
        }
        GtkWidget* row=device_status_row(member(device,"name"),subtitle,member(device,"driver_bound","false")=="true",detail_modalias);
        const std::string search_text=member(device,"name")+" "+subtitle+" "+detail_modalias+" "+interface_search;
        g_object_set_data_full(G_OBJECT(row),"search-text",g_strdup(search_text.c_str()),g_free);
        gtk_list_box_append(GTK_LIST_BOX(list),row);
    }
    if(count) {
        g_signal_connect(search,"search-changed",G_CALLBACK(+[](GtkSearchEntry* entry,gpointer data){
            gtk_list_box_invalidate_filter(GTK_LIST_BOX(data));
        }),list);
        gtk_list_box_set_filter_func(GTK_LIST_BOX(list),+[](GtkListBoxRow* row,gpointer data)->gboolean {
            const char* query=gtk_editable_get_text(GTK_EDITABLE(data));
            if(!query || !*query) return TRUE;
            GtkWidget* child=gtk_list_box_row_get_child(row);
        const char* source=static_cast<const char*>(g_object_get_data(G_OBJECT(child),"search-text"));
            gchar* folded_query=g_utf8_casefold(query,-1);
            gchar* folded_source=g_utf8_casefold(source?source:"",-1);
            const gboolean match=folded_query && folded_source && g_strstr_len(folded_source,-1,folded_query)!=nullptr;
            g_free(folded_query);
            g_free(folded_source);
            return match;
        },search,nullptr);
        adw_preferences_group_add(ADW_PREFERENCES_GROUP(group),list);
        gtk_box_append(GTK_BOX(box),group);
    } else {
        GtkWidget* empty=adw_status_page_new();
        adw_status_page_set_title(ADW_STATUS_PAGE(empty),_("No hardware devices detected"));
        adw_status_page_set_description(ADW_STATUS_PAGE(empty),_("The host hardware inventory could not be read."));
        adw_status_page_set_icon_name(ADW_STATUS_PAGE(empty),resolve_icon_name("computer-symbolic"));
        gtk_box_append(GTK_BOX(box),empty);
    }
    gtk_stack_add_named(state.stack,scroll,"All Devices");
}

void confirm_dkms_rebuild() {
    if(!state.window) return;
    GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_DESTROY_WITH_PARENT,GTK_MESSAGE_WARNING,GTK_BUTTONS_NONE,"%s",_("Rebuild DKMS modules?"));
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("DKMS will rebuild registered third-party kernel modules for the currently running kernel. Matching kernel headers are required."));
    gtk_dialog_add_buttons(GTK_DIALOG(dialog),_("Cancel"),GTK_RESPONSE_CANCEL,_("Rebuild"),GTK_RESPONSE_ACCEPT,nullptr);
    g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int response,gpointer){
        if(response==GTK_RESPONSE_ACCEPT) run_async([](){return pdm_dkms_rebuild_json();},_("DKMS: "),true,true);
        gtk_window_destroy(GTK_WINDOW(dialog));
    }),nullptr);
    gtk_window_present(GTK_WINDOW(dialog));
}

void kernel_page(JsonObject* root) {
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    JsonObject* kernel=root?object_member(root,"kernel"):nullptr;
    GtkWidget* runtime=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(runtime),_("Running Kernel"));
    add_info_row(runtime,_("Kernel Version"),member(kernel,"running_kernel"));
    add_status_row(runtime,_("Kernel Modules Directory"),
        member(kernel,"kernel_modules_directory","false")=="true"?_("Available"):_("Missing"),
        member(kernel,"kernel_modules_directory","false")=="true");
    add_status_row(runtime,_("Kernel Headers"),
        member(kernel,"headers_available","false")=="true"?_("Headers package detected"):_("No kernel headers package detected"),
        member(kernel,"headers_available","false")=="true");
    add_status_row(runtime,_("DKMS"),
        member(kernel,"dkms_installed","false")=="true"?_("DKMS is installed"):_("DKMS is not installed"),
        member(kernel,"dkms_installed","false")=="true");
    const std::string dkms=member(kernel,"dkms_status","");
    if(!dkms.empty()) add_info_row(runtime,_("DKMS Status"),dkms);
    GtkWidget* actions=gtk_flow_box_new();
    gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(actions),GTK_SELECTION_NONE);
    gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(actions),1);
    gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(actions),2);
    gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(actions),8);
    gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(actions),8);
    if(member(kernel,"headers_available","false")!="true") {
        const std::string headers=member(kernel,"headers_package","");
        if(!headers.empty()) {
            GtkWidget* install_headers=gtk_button_new_with_label(_("Install matching kernel headers"));
            auto* header_package_data=new std::string(headers);
            g_signal_connect_data(install_headers,"clicked",G_CALLBACK(+[](GtkButton*,gpointer data){confirm_package_action(*static_cast<std::string*>(data));}),header_package_data,+[](gpointer data,GClosure*){delete static_cast<std::string*>(data);},G_CONNECT_DEFAULT);
            gtk_flow_box_append(GTK_FLOW_BOX(actions),install_headers);
        } else {
            add_info_row(runtime,_("Header package"),_("Matching header package could not be identified; automatic installation is disabled."));
        }
    }
    if(member(kernel,"dkms_installed","false")!="true") {
        GtkWidget* install_dkms=gtk_button_new_with_label(_("Install DKMS"));
        g_signal_connect(install_dkms,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){confirm_package_action("dkms");}),nullptr);
        gtk_flow_box_append(GTK_FLOW_BOX(actions),install_dkms);
    } else if(member(kernel,"headers_available","false")=="true") {
        GtkWidget* rebuild=gtk_button_new_with_label(_("Rebuild DKMS modules"));
        gtk_widget_add_css_class(rebuild,"suggested-action");
        g_signal_connect(rebuild,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){confirm_dkms_rebuild();}),nullptr);
        gtk_flow_box_append(GTK_FLOW_BOX(actions),rebuild);
    }
    if(gtk_widget_get_first_child(actions)) gtk_box_append(GTK_BOX(box),actions);
    gtk_box_append(GTK_BOX(box),runtime);

    auto add_package_group=[&](const char* title,const char* key,const char* empty_text) {
        GtkWidget* group=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),title);
        JsonArray* items=kernel?array_member(kernel,key):nullptr;
        if(items && json_array_get_length(items)>0) {
            for(guint index=0;index<json_array_get_length(items);++index) {
                const char* value=json_array_get_string_element(items,index);
                if(value) add_info_row(group,"",value);
            }
        } else {
            add_info_row(group,_("Status"),empty_text);
        }
        gtk_box_append(GTK_BOX(box),group);
    };
    add_package_group(_("Installed Kernel Packages"),"kernel_packages",_("No kernel packages were found through pacman."));
    add_package_group(_("Installed Firmware Packages"),"firmware_packages",_("No linux-firmware packages were detected."));
    add_package_group(_("Boot Images"),"boot_images",_("No matching kernel or initramfs image was found in /boot."));
    gtk_stack_add_named(state.stack,scroll,"Kernel & DKMS");
}

void info_page(JsonObject* root){
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    if(root){
        JsonObject* gpu=object_member(root,"gpu");
        JsonObject* sys=object_member(root,"system");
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
        add_info_row(env,_("Hostname"),member(sys,"hostname"));
        add_info_row(env,_("Display Server"),member(sys,"session"));
        if(member(sys,"chassis","")!="")add_info_row(env,_("Chassis"),member(sys,"chassis"));
        gtk_box_append(GTK_BOX(box),env);
        GtkWidget* features=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(features),_("Platform Features"));
        add_info_row(features,_("Hybrid Graphics"),member(sys,"hybrid_graphics")=="true"?_("Enabled"):_("Disabled"));
        const bool secure_boot_available=member(sys,"secure_boot_available","false")=="true";
        add_info_row(features,_("Secure Boot"),!secure_boot_available?_("Unknown / not supported"):(member(sys,"secure_boot")=="true"?_("Enabled"):_("Disabled")));
        gtk_box_append(GTK_BOX(box),features);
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

std::string format_database_time(const std::string& raw) {
    try {
        const gint64 seconds=std::stoll(raw);
        if(seconds<=0) return _("Not updated yet");
        GDateTime* date=g_date_time_new_from_unix_local(seconds);
        if(!date) return _("Unknown");
        gchar* formatted=g_date_time_format(date,"%Y-%m-%d %H:%M");
        const std::string result=formatted?formatted:_("Unknown");
        g_free(formatted);
        g_date_time_unref(date);
        return result;
    } catch(...) {
        return _("Unknown");
    }
}

void database_page() {
    GtkWidget* scroll=page_shell();
    GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));
    GtkWidget* update_group=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(update_group),_("Database Updates"));
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(update_group),_("Hardware ID databases are checked automatically and cached locally."));
    GtkWidget* update_row=adw_action_row_new();
    adw_preferences_row_set_title(ADW_PREFERENCES_ROW(update_row),_("Refresh hardware databases"));
    adw_action_row_set_subtitle(ADW_ACTION_ROW(update_row),_("Check the trusted upstream PCI and USB ID sources."));
    GtkWidget* update=gtk_button_new_with_label(_("Update now"));
    gtk_widget_add_css_class(update,"suggested-action");
    g_signal_connect(update,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){update_databases_async(true);}),nullptr);
    adw_action_row_add_suffix(ADW_ACTION_ROW(update_row),update);
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(update_group),update_row);
    gtk_box_append(GTK_BOX(box),update_group);

    GtkWidget* file_group=adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(file_group),_("Firmware package lookup"));
    adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(file_group),_("The pacman file database identifies which repository packages provide missing firmware files."));
    GtkWidget* file_row=adw_action_row_new();
    adw_preferences_row_set_title(ADW_PREFERENCES_ROW(file_row),_("Pacman file database"));
    adw_action_row_set_subtitle(ADW_ACTION_ROW(file_row),_("Sync repository file lists without upgrading or installing packages."));
    GtkWidget* sync_files=gtk_button_new_with_label(_("Sync file lists"));
    gtk_widget_add_css_class(sync_files,"suggested-action");
    g_signal_connect(sync_files,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){confirm_file_database_sync();}),nullptr);
    adw_action_row_add_suffix(ADW_ACTION_ROW(file_row),sync_files);
    adw_preferences_group_add(ADW_PREFERENCES_GROUP(file_group),file_row);
    gtk_box_append(GTK_BOX(box),file_group);

    JsonNode* node=parse_json(pdm_database_status_json());
    JsonObject* root=node && JSON_NODE_HOLDS_OBJECT(node)?json_node_get_object(node):nullptr;
    const std::array<std::pair<const char*,const char*>,2> databases{{
        {"pci",_("PCI ID database")},
        {"usb",_("USB ID database")}
    }};
    for(const auto& item:databases) {
        JsonObject* metadata=root?object_member(root,item.first):nullptr;
        GtkWidget* group=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group),item.second);
        const std::string source=member(metadata,"source",_("Upstream source unavailable"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(group),source.c_str());
        const bool available=member(metadata,"available","false")=="true";
        const std::string state_text=available?_("Cached and validated"):_("No valid local cache");
        add_status_row(group,_("Local cache"),state_text,available);
        if(available) {
            add_info_row(group,_("Last updated"),format_database_time(member(metadata,"updated_at","0")));
            add_info_row(group,_("Cached size"),human_size(member(metadata,"size_bytes","0")));
            const std::string digest=member(metadata,"sha256","");
            if(!digest.empty()) add_info_row(group,_("Local SHA-256 fingerprint"),digest);
        } else {
            add_info_row(group,_("Status"),_("The application will use system-provided hardware ID files when available."));
        }
        gtk_box_append(GTK_BOX(box),group);
    }
    if(root) {
        GtkWidget* fallback_group=adw_preferences_group_new();
        adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(fallback_group),_("System-provided fallback files"));
        adw_preferences_group_set_description(ADW_PREFERENCES_GROUP(fallback_group),_("These operating-system files are used when a downloaded ID cache is unavailable."));
        const std::array<std::pair<const char*,const char*>,2> system_files{{
            {"system_pci",_("System PCI IDs")},
            {"system_usb",_("System USB IDs")}
        }};
        for(const auto& item:system_files) {
            JsonObject* metadata=object_member(root,item.first);
            const bool available=member(metadata,"available","false")=="true";
            const std::string path=member(metadata,"path","");
            add_status_row(fallback_group,item.second,available?path:_("Not found"),available);
        }
        gtk_box_append(GTK_BOX(box),fallback_group);
    }
    if(!root) {
        GtkWidget* empty=adw_status_page_new();
        adw_status_page_set_title(ADW_STATUS_PAGE(empty),_("Database status unavailable"));
        adw_status_page_set_description(ADW_STATUS_PAGE(empty),_("The local hardware database metadata could not be read."));
        adw_status_page_set_icon_name(ADW_STATUS_PAGE(empty),resolve_icon_name("dialog-warning-symbolic"));
        gtk_box_append(GTK_BOX(box),empty);
    }
    if(node) json_node_unref(node);
    gtk_stack_add_named(state.stack,scroll,"Databases");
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
    gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(actions),12);
    gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(actions),12);
    gtk_flow_box_set_homogeneous(GTK_FLOW_BOX(actions),TRUE);gtk_widget_set_margin_top(actions,12);gtk_widget_set_margin_bottom(actions,12);gtk_widget_set_margin_start(actions,12);gtk_widget_set_margin_end(actions,12);
    GtkWidget* create=gtk_button_new_with_label(_("Create Backup"));
    gtk_widget_add_css_class(create,"suggested-action");
    g_signal_connect(create,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){run_async([](){return pdm_backup_create_json();},_("Backup created: "),false,true);}),nullptr);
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
    GtkWidget* backup_search=gtk_search_entry_new();
    gtk_search_entry_set_placeholder_text(GTK_SEARCH_ENTRY(backup_search),_("Search backups by name or date"));
    gtk_widget_set_hexpand(backup_search,TRUE);
    gtk_box_append(GTK_BOX(box),backup_search);
    state.backup_list=GTK_LIST_BOX(gtk_list_box_new());
    GtkWidget* backup_placeholder=gtk_label_new(_("No matching backups"));
    gtk_widget_set_margin_top(backup_placeholder,18);
    gtk_widget_set_margin_bottom(backup_placeholder,18);
    gtk_list_box_set_placeholder(state.backup_list,backup_placeholder);
    gtk_list_box_set_selection_mode(state.backup_list,GTK_SELECTION_SINGLE);
    gtk_list_box_set_filter_func(state.backup_list,+[](GtkListBoxRow* row,gpointer data)->gboolean {
        const char* query=gtk_editable_get_text(GTK_EDITABLE(data));
        if(!query||!*query) return TRUE;
        GtkWidget* child=gtk_list_box_row_get_child(row);
        const char* source=static_cast<const char*>(g_object_get_data(G_OBJECT(child),"backup-search"));
        gchar* folded_query=g_utf8_casefold(query,-1);
        gchar* folded_source=g_utf8_casefold(source?source:"",-1);
        const gboolean match=folded_query&&folded_source&&g_strstr_len(folded_source,-1,folded_query)!=nullptr;
        g_free(folded_query);
        g_free(folded_source);
        return match;
    },backup_search,nullptr);
    g_signal_connect(backup_search,"search-changed",G_CALLBACK(+[](GtkSearchEntry*,gpointer data){
        gtk_list_box_invalidate_filter(GTK_LIST_BOX(data));
    }),state.backup_list);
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
            const std::string subtitle=member(o,"package_count","0")+" "+_("packages")+" • "+member(o,"date")+" • "+human_size(member(o,"size_bytes","0"));
            adw_action_row_set_subtitle(ADW_ACTION_ROW(row),subtitle.c_str());
            g_object_set_data_full(G_OBJECT(row),"backup-path",g_strdup(path.c_str()),g_free);
            const std::string search_text=name+" "+member(o,"date")+" "+subtitle;
            g_object_set_data_full(G_OBJECT(row),"backup-search",g_strdup(search_text.c_str()),g_free);
            gtk_list_box_append(state.backup_list,row);
        }
        json_node_unref(n);
    }
    if(gtk_widget_get_first_child(GTK_WIDGET(state.backup_list))==nullptr){
        GtkWidget* row=adw_action_row_new();
        adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),_("No backups found"));
        adw_action_row_set_subtitle(ADW_ACTION_ROW(row),_("Create a backup to preserve the installed driver package list."));
        g_object_set_data_full(G_OBJECT(row),"backup-search",g_strdup(_("No backups found")),g_free);
        gtk_list_box_append(state.backup_list,row);
    }
}
void logs_page(){GtkWidget* scroll=page_shell();GtkWidget* box=GTK_WIDGET(g_object_get_data(G_OBJECT(scroll),"page-box"));gtk_box_set_spacing(GTK_BOX(box),12);GtkWidget* header=gtk_flow_box_new();gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(header),GTK_SELECTION_NONE);gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(header),1);gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(header),2);gtk_flow_box_set_homogeneous(GTK_FLOW_BOX(header),FALSE);gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(header),12);gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(header),12);GtkWidget* label=gtk_label_new(_("Operation Log"));gtk_widget_add_css_class(label,"title-3");gtk_widget_set_hexpand(label,TRUE);align_label_to_start(label);gtk_flow_box_append(GTK_FLOW_BOX(header),label);GtkWidget* clear=gtk_button_new_with_label(_("Clear Logs"));gtk_button_set_icon_name(GTK_BUTTON(clear),resolve_icon_name("edit-clear-symbolic"));gtk_widget_add_css_class(clear,"flat");g_signal_connect(clear,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){state.logs.clear();persist_logs();gtk_text_buffer_set_text(state.log_buffer,"",0);}),nullptr);gtk_flow_box_append(GTK_FLOW_BOX(header),clear);gtk_box_append(GTK_BOX(box),header);GtkWidget* search=gtk_search_entry_new();gtk_search_entry_set_placeholder_text(GTK_SEARCH_ENTRY(search),_("Search operation logs"));gtk_widget_set_hexpand(search,TRUE);gtk_box_append(GTK_BOX(box),search);GtkWidget* frame=gtk_scrolled_window_new();gtk_scrolled_window_set_min_content_height(GTK_SCROLLED_WINDOW(frame),180);gtk_widget_set_vexpand(frame,TRUE);gtk_widget_set_hexpand(frame,TRUE);gtk_widget_add_css_class(frame,"card");GtkWidget* view=gtk_text_view_new();gtk_text_view_set_editable(GTK_TEXT_VIEW(view),FALSE);gtk_text_view_set_monospace(GTK_TEXT_VIEW(view),TRUE);gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(view),GTK_WRAP_WORD_CHAR);gtk_text_view_set_top_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_bottom_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_left_margin(GTK_TEXT_VIEW(view),12);gtk_text_view_set_right_margin(GTK_TEXT_VIEW(view),12);state.log_buffer=gtk_text_view_get_buffer(GTK_TEXT_VIEW(view));gtk_text_buffer_set_text(state.log_buffer,state.logs.c_str(),-1);g_signal_connect(search,"search-changed",G_CALLBACK((+[](GtkSearchEntry* entry,gpointer data){GtkTextView* view=GTK_TEXT_VIEW(data);GtkTextBuffer* buffer=gtk_text_view_get_buffer(view);const char* query=gtk_editable_get_text(GTK_EDITABLE(entry));GtkTextIter start,match_start,match_end;gtk_text_buffer_get_start_iter(buffer,&start);if(query&&*query&&gtk_text_iter_forward_search(&start,query,GTK_TEXT_SEARCH_CASE_INSENSITIVE,&match_start,&match_end,nullptr)){gtk_text_buffer_select_range(buffer,&match_start,&match_end);gtk_text_view_scroll_to_iter(view,&match_start,0.1,FALSE,0,0);}else{gtk_text_buffer_place_cursor(buffer,&start);}})),view);gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(frame),view);gtk_box_append(GTK_BOX(box),frame);gtk_stack_add_named(state.stack,scroll,"Logs");}
void update_sidebar();
void select_page(GtkListBoxRow* row);
void schedule_ui_self_test();
void refresh_all_with(char* snapshot_raw) {
    const char* visible=state.stack?gtk_stack_get_visible_child_name(state.stack):nullptr;
    std::string selected=visible?visible:"GPU";
    while(GtkWidget* child=gtk_widget_get_first_child(GTK_WIDGET(state.stack)))gtk_stack_remove(state.stack,child);
    state.backup_list=nullptr;
    JsonNode* snapshot=parse_json(snapshot_raw);
    JsonObject* root=snapshot&&JSON_NODE_HOLDS_OBJECT(snapshot)?json_node_get_object(snapshot):nullptr;
    state.profiles=load_profiles_from(root?array_member(root,"profiles"):nullptr);
    if(root){
        JsonObject* gpu=object_member(root,"gpu");
        JsonObject* sys=object_member(root,"system");
        state.sidebar_subtitles[0]=member(gpu,"vendor","Graphics");
        const std::string model=member(gpu,"model","");
        if(!model.empty())state.sidebar_subtitles[0]+=" ("+model+")";
        JsonArray* devices=array_member(root,"devices");
        guint networks=0;
        guint audio_devices=0;
        bool bluetooth_detected=false;
        bool bluetooth_service_active=false;
        if(devices)for(guint i=0;i<json_array_get_length(devices);++i){
            JsonObject* d=json_array_get_object_element(devices,i);
            if(device_has_category(d,"Network"))++networks;
            if(device_has_category(d,"Audio"))++audio_devices;
            if(device_has_category(d,"Bluetooth")){
                bluetooth_detected=true;
                if(member(d,"service_active","")=="true") bluetooth_service_active=true;
            }
        }
        state.sidebar_subtitles[1]=std::to_string(networks)+" "+_("device(s)");
        state.sidebar_subtitles[2]=std::to_string(audio_devices)+" "+_("device(s)");
        state.sidebar_subtitles[3]=!bluetooth_detected?_("Not detected"):(bluetooth_service_active?_("Service active"):_("Service inactive"));
        state.sidebar_subtitles[4]=member(sys,"os","Parch GNU/Linux");
        JsonObject* kernel=object_member(root,"kernel");
        state.sidebar_subtitles[5]=_("Driver backups");
        state.sidebar_subtitles[6]=_("Operation logs");
        state.sidebar_subtitles[7]=std::to_string(devices?json_array_get_length(devices):0)+" "+_("device(s)");
        state.sidebar_subtitles[8]=member(kernel,"dkms_installed","false")=="true"?_("DKMS installed"):_("DKMS not installed");
        state.sidebar_subtitles[9]=_("PCI / USB ID databases");
    }
    profile_page("GPU",_("GPU"),_("Graphics adapters detected by system prober"),root);
    profile_page("Network",_("Network"),_("Network interfaces detected by system prober"),root);
    profile_page("Audio",_("Audio"),_("Audio cards and controllers detected"),root);
    profile_page("Bluetooth",_("Bluetooth"),_("Bluetooth controllers and USB adapters"),root);
    all_devices_page(root);
    kernel_page(root);
    info_page(root);
    if(snapshot)json_node_unref(snapshot);
    backup_page();
    logs_page();
    database_page();
    update_sidebar();
    if(state.stack && gtk_stack_get_child_by_name(state.stack,selected.c_str())) gtk_stack_set_visible_child_name(state.stack,selected.c_str());
    if(state.sidebar) {
        GtkListBoxRow* selected_row=nullptr;
        for(GtkWidget* child=gtk_widget_get_first_child(GTK_WIDGET(state.sidebar));child;child=gtk_widget_get_next_sibling(child)) {
            const char* key=static_cast<const char*>(g_object_get_data(G_OBJECT(child),"page-key"));
            if(key && selected==key) { selected_row=GTK_LIST_BOX_ROW(child); break; }
        }
        if(!selected_row) selected_row=gtk_list_box_get_row_at_index(state.sidebar,0);
        if(selected_row) {
            gtk_list_box_select_row(state.sidebar,selected_row);
        }
    }
    schedule_ui_self_test();
}
void schedule_ui_self_test() {
    if(!g_getenv("PARCH_DM_UI_SELF_TEST") || state.ui_self_test_scheduled || !state.stack || !state.sidebar) return;
    state.ui_self_test_scheduled=true;
    g_idle_add(+[](gpointer)->gboolean {
        static constexpr std::array<const char*,10> expected{{
            "GPU","Network","Audio","Bluetooth","All Devices",
            "Kernel & DKMS","System Info","Backup","Logs","Databases"
        }};
        bool ok=true;
        if(json_quote("a\nb\"c") != "\"a\\nb\\\"c\"") {
            g_printerr("PDM_UI_SELF_TEST_FAIL: JSON string escaping is invalid\\n");
            ok=false;
        }
        for(const char* name:expected) {
            GtkWidget* page=gtk_stack_get_child_by_name(state.stack,name);
            if(!page) {
                g_printerr("PDM_UI_SELF_TEST_FAIL: missing page %s\n",name);
                ok=false;
                continue;
            }
            gtk_stack_set_visible_child_name(state.stack,name);
            if(g_strcmp0(gtk_stack_get_visible_child_name(state.stack),name)!=0) {
                g_printerr("PDM_UI_SELF_TEST_FAIL: cannot select page %s\n",name);
                ok=false;
            }
        }
        guint sidebar_count=0;
        for(GtkWidget* child=gtk_widget_get_first_child(GTK_WIDGET(state.sidebar));child;child=gtk_widget_get_next_sibling(child)) ++sidebar_count;
        const guint stack_count=g_list_model_get_n_items(G_LIST_MODEL(gtk_stack_get_pages(state.stack)));
        if(sidebar_count!=expected.size()) {
            g_printerr("PDM_UI_SELF_TEST_FAIL: expected 10 sidebar entries, found %u\n",sidebar_count);
            ok=false;
        }
        if(stack_count!=expected.size()) {
            g_printerr("PDM_UI_SELF_TEST_FAIL: expected 10 stack pages, found %u\n",stack_count);
            ok=false;
        }
        state.ui_self_test_failed=!ok;
        if(ok) g_print("PDM_UI_SELF_TEST_OK: 10 pages, 10 navigation entries, all pages selectable\n");
        g_application_quit(G_APPLICATION(state.app));
        return G_SOURCE_REMOVE;
    },nullptr);
}
void refresh_all() {
    if(!state.stack || !state.window) return;
    if(state.refresh_running) { state.refresh_pending=true; return; }
    state.refresh_running=true;
    state.refresh_pending=false;
    set_busy(true);
    g_application_hold(G_APPLICATION(state.app));
    std::thread([]() {
        char* snapshot_raw=pdm_snapshot_json();
        struct RefreshResult { char* snapshot; };
        auto* result=new RefreshResult{snapshot_raw};
        g_main_context_invoke(nullptr,+[](gpointer data)->gboolean {
            auto* result=static_cast<RefreshResult*>(data);
            state.refresh_running=false;
            if(state.window && state.stack) {
                refresh_all_with(result->snapshot);
            } else {
                if(result->snapshot) pdm_free_string(result->snapshot);
            }
            const bool refresh_again=state.refresh_pending;
            state.refresh_pending=false;
            delete result;
            set_busy(false);
            if(refresh_again && state.window && state.stack) refresh_all();
            g_application_release(G_APPLICATION(state.app));
            return G_SOURCE_REMOVE;
        },result);
    }).detach();
}
void select_page(GtkListBoxRow* row) {
    if(!row) return;
    const char* key=static_cast<const char*>(g_object_get_data(G_OBJECT(row),"page-key"));
    if(!key) return;
    const char* title=static_cast<const char*>(g_object_get_data(G_OBJECT(row),"page-title"));
    if(!title) title=key;
    if(state.stack && gtk_stack_get_child_by_name(state.stack,key)) {
        gtk_stack_set_visible_child_name(state.stack,key);
    }
    const char* subtitle=_("Parch Driver Manager");
    if(g_str_equal(key,"GPU")) subtitle=_("Graphics Drivers");
    else if(g_str_equal(key,"Network")) subtitle=_("Network Interfaces");
    else if(g_str_equal(key,"Audio")) subtitle=_("Audio Stack");
    else if(g_str_equal(key,"Bluetooth")) subtitle=_("Bluetooth Services");
    else if(g_str_equal(key,"All Devices")) subtitle=_("Complete Hardware Inventory");
    else if(g_str_equal(key,"Kernel & DKMS")) subtitle=_("Kernel packages, modules and firmware");
    else if(g_str_equal(key,"System Info")) subtitle=_("Hardware and OS Details");
    else if(g_str_equal(key,"Backup")) subtitle=_("Manage driver backups");
    else if(g_str_equal(key,"Logs")) subtitle=_("Activity and Event Logs");
    else if(g_str_equal(key,"Databases")) subtitle=_("Hardware ID databases");
    if(state.content_title) {
        adw_window_title_set_title(state.content_title,title);
        adw_window_title_set_subtitle(state.content_title,subtitle);
    }
    if(state.split && adw_overlay_split_view_get_collapsed(state.split)) {
        adw_overlay_split_view_set_show_sidebar(state.split,FALSE);
    }
}
void build_sidebar(){
    state.sidebar=GTK_LIST_BOX(gtk_list_box_new());
    gtk_list_box_set_selection_mode(state.sidebar,GTK_SELECTION_SINGLE);
    gtk_widget_add_css_class(GTK_WIDGET(state.sidebar),"navigation-sidebar");
    gtk_widget_add_css_class(GTK_WIDGET(state.sidebar),"boxed-list");
    gtk_widget_set_vexpand(GTK_WIDGET(state.sidebar),TRUE);
    const std::array<std::array<const char*,4>,10> pages{{{{"GPU",_("GPU"),"computer-symbolic",_("Graphics Drivers")}},{{"Network",_("Network"),"network-wireless-symbolic",_("Network Interfaces")}},{{"Audio",_("Audio"),"audio-card-symbolic",_("Audio Stack")}},{{"Bluetooth",_("Bluetooth"),"preferences-system-bluetooth-symbolic",_("Bluetooth Services")}},{{"System Info",_("System Info"),"preferences-system-symbolic",_("Hardware and OS Details")}},{{"Backup",_("Backup"),"drive-harddisk-symbolic",_("Manage driver backups")}},{{"Logs",_("Logs"),"text-x-generic-symbolic",_("Activity and Event Logs")}},{{"All Devices",_("All Devices"),"computer-symbolic",_("Complete Hardware Inventory")}},{{"Kernel & DKMS",_("Kernel & DKMS"),"applications-system-symbolic",_("Kernel packages, modules and firmware")}},{{"Databases",_("Databases"),"software-update-available-symbolic",_("Hardware ID databases")}}}};
    state.sidebar_rows.clear();
    for(guint i=0;i<pages.size();++i){
        const auto& item=pages[i];
        GtkWidget* row=adw_action_row_new();
        adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row),item[1]);
        adw_action_row_set_subtitle(ADW_ACTION_ROW(row),item[3]);
        GtkWidget* icon=themed_icon(item[2]);
        gtk_widget_set_margin_end(icon,8);
        adw_action_row_add_prefix(ADW_ACTION_ROW(row),icon);

        state.sidebar_rows.push_back(ADW_ACTION_ROW(row));
        gtk_list_box_append(state.sidebar,row);
        GtkListBoxRow* list_row=gtk_list_box_get_row_at_index(state.sidebar,static_cast<int>(i));
        if(list_row) {
            g_object_set_data_full(G_OBJECT(list_row),"page-key",g_strdup(item[0]),g_free);
            g_object_set_data_full(G_OBJECT(list_row),"page-title",g_strdup(item[1]),g_free);
        }
    }
    g_signal_connect(state.sidebar,"row-selected",G_CALLBACK(+[](GtkListBox*,GtkListBoxRow* row,gpointer){select_page(row);}),nullptr);
}
void update_sidebar(){
    for(guint i=0;i<state.sidebar_rows.size()&&i<state.sidebar_subtitles.size();++i){
        if(!state.sidebar_subtitles[i].empty())adw_action_row_set_subtitle(state.sidebar_rows[i],state.sidebar_subtitles[i].c_str());
    }
}
GtkWidget* settings_menu() {
    GMenu* root=g_menu_new();
    GMenu* appearance=g_menu_new();
    g_menu_append(appearance,_("System"),"app.theme-auto");
    g_menu_append(appearance,_("Light"),"app.theme-light");
    g_menu_append(appearance,_("Dark"),"app.theme-dark");
    GMenuItem* appearance_item=g_menu_item_new_submenu(_("Appearance"),G_MENU_MODEL(appearance));
    g_menu_append_item(root,appearance_item);
    g_object_unref(appearance_item);
    g_object_unref(appearance);

    GMenu* language=g_menu_new();
    g_menu_append(language,"English","app.language-en");
    g_menu_append(language,"فارسی","app.language-fa");
    GMenuItem* language_item=g_menu_item_new_submenu(_("Language (restart required)"),G_MENU_MODEL(language));
    g_menu_append_item(root,language_item);
    g_object_unref(language_item);
    g_object_unref(language);

    GMenu* actions=g_menu_new();
    g_menu_append(actions,_("Update hardware databases now"),"app.update-databases");
    g_menu_append(actions,_("Keyboard Shortcuts"),"app.shortcuts");
    g_menu_append(actions,_("About Parch Driver Manager"),"app.about");
    g_menu_append(actions,_("Quit"),"app.quit");
    g_menu_append_section(root,nullptr,G_MENU_MODEL(actions));
    g_object_unref(actions);

    GtkWidget* popover=gtk_popover_menu_new_from_model(G_MENU_MODEL(root));
    g_object_unref(root);
    return popover;
}

void add_application_action(GtkApplication* app,const char* name,GCallback callback) {
    GSimpleAction* action=g_simple_action_new(name,nullptr);
    g_signal_connect(action,"activate",callback,nullptr);
    g_action_map_add_action(G_ACTION_MAP(app),G_ACTION(action));
    g_object_unref(action);
}

void install_menu_actions(GtkApplication* app) {
    add_application_action(app,"theme-auto",G_CALLBACK(+[](GSimpleAction*,GVariant*){save_pref("theme","auto");apply_theme();}));
    add_application_action(app,"theme-light",G_CALLBACK(+[](GSimpleAction*,GVariant*){save_pref("theme","light");apply_theme();}));
    add_application_action(app,"theme-dark",G_CALLBACK(+[](GSimpleAction*,GVariant*){save_pref("theme","dark");apply_theme();}));
    add_application_action(app,"language-en",G_CALLBACK(+[](GSimpleAction*,GVariant*){save_pref("language","en");toast(_("Restart the application to apply the language change."));}));
    add_application_action(app,"language-fa",G_CALLBACK(+[](GSimpleAction*,GVariant*){save_pref("language","fa");toast(_("Restart the application to apply the language change."));}));
    add_application_action(app,"update-databases",G_CALLBACK(+[](GSimpleAction*,GVariant*){update_databases_async(true);}));
    add_application_action(app,"shortcuts",G_CALLBACK(+[](GSimpleAction*,GVariant*){
        if(!state.window)return;
        GtkWidget* dialog=gtk_message_dialog_new(GTK_WINDOW(state.window),GTK_DIALOG_MODAL,GTK_MESSAGE_INFO,GTK_BUTTONS_CLOSE,"%s",_("Keyboard Shortcuts"));
        gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog),"%s",_("Ctrl + R  Refresh hardware\nCtrl + Q  Quit application\nF1 / Ctrl + ?  Keyboard shortcuts"));
        g_signal_connect(dialog,"response",G_CALLBACK(+[](GtkDialog* dialog,int,gpointer){gtk_window_destroy(GTK_WINDOW(dialog));}),nullptr);
        gtk_window_present(GTK_WINDOW(dialog));
    }));
    add_application_action(app,"about",G_CALLBACK((+[](GSimpleAction*,GVariant*){
        if(!state.window)return;
        AdwAboutWindow* window=ADW_ABOUT_WINDOW(adw_about_window_new());
        adw_about_window_set_application_name(window,_("Parch Driver Manager"));
        adw_about_window_set_application_icon(window,APP_ID);
        adw_about_window_set_version(window,"2.0.0");
        adw_about_window_set_developer_name(window,"Parch GNU/Linux");
        static const char* developers[]={"Parch Linux Team",nullptr};
        adw_about_window_set_developers(window,developers);
        adw_about_window_set_copyright(window,"© 2026 Parch GNU/Linux");
        adw_about_window_set_comments(window,_("Hardware driver and firmware management for Parch GNU/Linux."));
        adw_about_window_set_translator_credits(window,_("Parch Linux Team"));
        adw_about_window_set_website(window,"https://github.com/Arvinkheradmand/Parch-Driver-Manager");
        adw_about_window_set_issue_url(window,"https://github.com/Arvinkheradmand/Parch-Driver-Manager/issues");
        adw_about_window_set_license_type(window,GTK_LICENSE_GPL_3_0);
        gtk_window_set_transient_for(GTK_WINDOW(window),GTK_WINDOW(state.window));
        gtk_window_present(GTK_WINDOW(window));
    })));
    add_application_action(app,"quit",G_CALLBACK(+[](GSimpleAction*,GVariant*){g_application_quit(G_APPLICATION(state.app));}));
}

void apply_css();
void activate(GApplication* app,gpointer){if(state.window){gtk_window_present(GTK_WINDOW(state.window));return;}state.window=ADW_APPLICATION_WINDOW(adw_application_window_new(GTK_APPLICATION(app)));apply_theme();apply_css();gtk_window_set_title(GTK_WINDOW(state.window),_("Parch Driver Manager"));const int saved_w=g_key_file_get_integer(preferences,"Window","width",nullptr);const int saved_h=g_key_file_get_integer(preferences,"Window","height",nullptr);gtk_window_set_default_size(GTK_WINDOW(state.window),saved_w>0?std::clamp(saved_w,320,4096):950,saved_h>0?std::clamp(saved_h,280,4096):680);if(g_key_file_get_boolean(preferences,"Window","maximized",nullptr))gtk_window_maximize(GTK_WINDOW(state.window));GSimpleAction* refresh_action=g_simple_action_new("refresh",nullptr);g_signal_connect(refresh_action,"activate",G_CALLBACK(+[](GSimpleAction*,GVariant*){refresh_all();toast(_("Hardware information refreshed"));}),nullptr);g_action_map_add_action(G_ACTION_MAP(state.window),G_ACTION(refresh_action));g_object_unref(refresh_action);static const char* refresh_accels[]={"<primary>r",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(state.app),"win.refresh",refresh_accels);
    g_signal_connect(state.window,"close-request",G_CALLBACK(+[](GtkWindow* w,gpointer){g_key_file_set_boolean(preferences,"Window","maximized",gtk_window_is_maximized(w));if(!gtk_window_is_maximized(w)){g_key_file_set_integer(preferences,"Window","width",gtk_widget_get_width(GTK_WIDGET(w)));g_key_file_set_integer(preferences,"Window","height",gtk_widget_get_height(GTK_WIDGET(w)));}gsize n=0;gchar* data=g_key_file_to_data(preferences,&n,nullptr);gchar* dir=g_path_get_dirname(preference_path.c_str());g_mkdir_with_parents(dir,0700);g_file_set_contents(preference_path.c_str(),data,static_cast<gssize>(n),nullptr);g_free(dir);g_free(data);state.package_queue.clear();state.window=nullptr;state.split=nullptr;state.stack=nullptr;state.backup_list=nullptr;state.log_buffer=nullptr;state.progress=nullptr;state.cancel_queue_button=nullptr;state.sidebar=nullptr;state.content_title=nullptr;if(state.database_timer_id){g_source_remove(state.database_timer_id);state.database_timer_id=0;}return FALSE;}),nullptr);
    AdwToastOverlay* overlay=ADW_TOAST_OVERLAY(adw_toast_overlay_new());adw_application_window_set_content(state.window,GTK_WIDGET(overlay));state.split=ADW_OVERLAY_SPLIT_VIEW(adw_overlay_split_view_new());adw_overlay_split_view_set_min_sidebar_width(state.split,240);adw_overlay_split_view_set_max_sidebar_width(state.split,300);adw_overlay_split_view_set_show_sidebar(state.split,TRUE);adw_toast_overlay_set_child(overlay,GTK_WIDGET(state.split));
    GtkWidget* sidebar_toolbar=adw_toolbar_view_new();
     GtkWidget* side_header=adw_header_bar_new();gtk_widget_add_css_class(side_header,"flat");GtkWidget* side_title=adw_window_title_new(_("Parch Drivers"),_("Categories"));adw_header_bar_set_title_widget(ADW_HEADER_BAR(side_header),side_title);GtkWidget* side_refresh=gtk_button_new_from_icon_name(resolve_icon_name("view-refresh-symbolic"));gtk_widget_add_css_class(side_refresh,"flat");gtk_widget_set_tooltip_text(side_refresh,_("Refresh hardware detection"));g_signal_connect(side_refresh,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){refresh_all();toast(_("Hardware information refreshed"));}),nullptr);adw_header_bar_pack_start(ADW_HEADER_BAR(side_header),side_refresh);adw_toolbar_view_add_top_bar(ADW_TOOLBAR_VIEW(sidebar_toolbar),side_header);
     GtkWidget* side_scroll=gtk_scrolled_window_new();gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(side_scroll),GTK_POLICY_NEVER,GTK_POLICY_AUTOMATIC);GtkWidget* sidebar_box=gtk_box_new(GTK_ORIENTATION_VERTICAL,8);gtk_widget_set_margin_top(sidebar_box,8);gtk_widget_set_margin_bottom(sidebar_box,8);gtk_widget_set_margin_start(sidebar_box,8);gtk_widget_set_margin_end(sidebar_box,8);gtk_widget_set_vexpand(sidebar_box,TRUE);build_sidebar();gtk_box_append(GTK_BOX(sidebar_box),GTK_WIDGET(state.sidebar));gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(side_scroll),sidebar_box);adw_toolbar_view_set_content(ADW_TOOLBAR_VIEW(sidebar_toolbar),side_scroll);adw_overlay_split_view_set_sidebar(state.split,sidebar_toolbar);
     GtkWidget* content_toolbar=adw_toolbar_view_new();GtkWidget* header=adw_header_bar_new();gtk_widget_add_css_class(header,"flat");GtkWidget* title=adw_window_title_new(_("Select a Category"),_("Parch Driver Manager"));state.content_title=ADW_WINDOW_TITLE(title);adw_header_bar_set_title_widget(ADW_HEADER_BAR(header),title);GtkWidget* toggle=gtk_button_new_from_icon_name(resolve_icon_name("sidebar-show-symbolic"));gtk_widget_add_css_class(toggle,"flat");gtk_widget_set_tooltip_text(toggle,_("Toggle Sidebar"));g_signal_connect(toggle,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){adw_overlay_split_view_set_show_sidebar(state.split,!adw_overlay_split_view_get_show_sidebar(state.split));}),nullptr);adw_header_bar_pack_start(ADW_HEADER_BAR(header),toggle);GtkWidget* menu=gtk_menu_button_new();gtk_menu_button_set_icon_name(GTK_MENU_BUTTON(menu),resolve_icon_name("open-menu-symbolic"));gtk_widget_set_tooltip_text(menu,_("Menu"));gtk_menu_button_set_popover(GTK_MENU_BUTTON(menu),settings_menu());adw_header_bar_pack_end(ADW_HEADER_BAR(header),menu);adw_toolbar_view_add_top_bar(ADW_TOOLBAR_VIEW(content_toolbar),header);GtkWidget* progress_row=gtk_box_new(GTK_ORIENTATION_HORIZONTAL,8);state.progress=GTK_PROGRESS_BAR(gtk_progress_bar_new());gtk_progress_bar_set_show_text(state.progress,FALSE);gtk_widget_set_hexpand(GTK_WIDGET(state.progress),TRUE);gtk_widget_set_visible(GTK_WIDGET(state.progress),FALSE);gtk_box_append(GTK_BOX(progress_row),GTK_WIDGET(state.progress));state.cancel_queue_button=gtk_button_new_with_label(_("Cancel queued"));gtk_widget_add_css_class(state.cancel_queue_button,"flat");gtk_widget_set_visible(state.cancel_queue_button,FALSE);gtk_widget_set_tooltip_text(state.cancel_queue_button,_("Cancel all queued package transactions"));g_signal_connect(state.cancel_queue_button,"clicked",G_CALLBACK(+[](GtkButton*,gpointer){const guint count=static_cast<guint>(state.package_queue.size());if(!count)return;state.package_queue.clear();update_queue_controls();toast(std::to_string(count)+" "+(count==1?_("queued package operation cancelled"):_("queued package operations cancelled")));}),nullptr);gtk_box_append(GTK_BOX(progress_row),state.cancel_queue_button);adw_toolbar_view_add_top_bar(ADW_TOOLBAR_VIEW(content_toolbar),progress_row);GtkWidget* stack_box=gtk_box_new(GTK_ORIENTATION_VERTICAL,0);gtk_widget_set_vexpand(stack_box,TRUE);state.stack=GTK_STACK(gtk_stack_new());gtk_stack_set_transition_type(state.stack,GTK_STACK_TRANSITION_TYPE_CROSSFADE);gtk_stack_set_transition_duration(state.stack,250);gtk_widget_set_vexpand(GTK_WIDGET(state.stack),TRUE);gtk_widget_set_hexpand(GTK_WIDGET(state.stack),TRUE);gtk_box_append(GTK_BOX(stack_box),GTK_WIDGET(state.stack));adw_toolbar_view_set_content(ADW_TOOLBAR_VIEW(content_toolbar),stack_box);adw_overlay_split_view_set_content(state.split,content_toolbar);
     AdwBreakpointCondition* narrow_condition=adw_breakpoint_condition_parse("max-width: 720px");if(narrow_condition){AdwBreakpoint* narrow=adw_breakpoint_new(narrow_condition);GValue collapsed=G_VALUE_INIT;g_value_init(&collapsed,G_TYPE_BOOLEAN);g_value_set_boolean(&collapsed,TRUE);adw_breakpoint_add_setter(narrow,G_OBJECT(state.split),"collapsed",&collapsed);g_value_unset(&collapsed);adw_application_window_add_breakpoint(state.window,narrow);}
     refresh_all();gtk_window_present(GTK_WINDOW(state.window));
    if(!g_getenv("PARCH_DM_UI_SELF_TEST")) {
        update_databases_async(false);
        if(!state.database_timer_id) state.database_timer_id=g_timeout_add_seconds(3600,+[](gpointer)->gboolean{update_databases_async(false);return G_SOURCE_CONTINUE;},nullptr);
    }
}
void apply_css(){GtkCssProvider* css=gtk_css_provider_new();gtk_css_provider_load_from_data(css,".navigation-sidebar row { min-height:48px; padding:6px 12px; border-radius:8px; margin:2px 6px; } .navigation-sidebar row label.title { font-weight:600; font-size:0.95em; } .navigation-sidebar row label.subtitle { font-size:0.8em; opacity:0.7; } .navigation-sidebar row image { opacity:0.85; } .success-icon { color:@success_color; } .warning-icon { color:@warning_color; } .error-icon { color:@error_color; } .card { background:@card_bg_color; border-radius:12px; padding:4px; border:1px solid @card_shade_color; } .status-badge { padding:2px 8px; border-radius:12px; font-size:0.8em; font-weight:600; } .pill { border-radius:9999px; padding:4px 16px; font-weight:600; } .driver-actions { min-width:0; } .driver-actions > flowboxchild { padding:0; }",-1);gtk_style_context_add_provider_for_display(gdk_display_get_default(),GTK_STYLE_PROVIDER(css),GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);g_object_unref(css);}
}
int main(int argc,char** argv){preferences=g_key_file_new();gchar* config=g_build_filename(g_get_user_config_dir(),"parch-driver-manager","settings.ini",nullptr);preference_path=config;g_free(config);g_key_file_load_from_file(preferences,preference_path.c_str(),G_KEY_FILE_KEEP_COMMENTS,nullptr);migrate_legacy_gsettings();load_logs();const char* language_override=g_getenv("PARCH_DM_LANG");std::string language=language_override?std::string(language_override):pref("language","");if(language.empty()){const char* system_locale=g_getenv("LC_MESSAGES");if(!system_locale||!*system_locale)system_locale=g_getenv("LANG");language=system_locale?system_locale:"en";}if(language.rfind("fa",0)==0)language="fa";else if(language.rfind("ar",0)==0)language="ar";else if(language.rfind("he",0)==0)language="he";else if(language.rfind("ur",0)==0)language="ur";else language="en";g_setenv("LANGUAGE",language.c_str(),TRUE);const bool rtl=language=="fa"||language=="ar"||language=="he"||language=="ur";gtk_widget_set_default_direction(rtl?GTK_TEXT_DIR_RTL:GTK_TEXT_DIR_LTR);setlocale(LC_ALL,"");const char* locale_dir="/usr/share/locale";if(g_getenv("FLATPAK_ID"))locale_dir="/app/share/locale";else if(g_getenv("APPDIR")){static std::string path=std::string(g_getenv("APPDIR"))+"/usr/share/locale";locale_dir=path.c_str();}bindtextdomain("parch-driver-manager",locale_dir);bind_textdomain_codeset("parch-driver-manager","UTF-8");textdomain("parch-driver-manager");AdwApplication* app=ADW_APPLICATION(adw_application_new(APP_ID,G_APPLICATION_DEFAULT_FLAGS));state.app=GTK_APPLICATION(app);install_menu_actions(GTK_APPLICATION(app));static const char* quit_accels[]={"<primary>q",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(app),"app.quit",quit_accels);static const char* shortcuts_accels[]={"<primary>question","F1",nullptr};gtk_application_set_accels_for_action(GTK_APPLICATION(app),"app.shortcuts",shortcuts_accels);g_signal_connect(app,"activate",G_CALLBACK(activate),nullptr);int status=g_application_run(G_APPLICATION(app),argc,argv);if(state.ui_self_test_failed)status=1;g_object_unref(app);g_key_file_unref(preferences);return status;}
