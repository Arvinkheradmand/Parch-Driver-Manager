#pragma once
#include <cstdint>
#include <cstddef>
extern "C" {
char* pdm_snapshot_json();
char* pdm_database_update_json(std::uint8_t force);
char* pdm_database_status_json();
char* pdm_file_database_sync_json();
char* pdm_device_details_json(const char* modalias);
char* pdm_package_plan_json(const char* package);
char* pdm_package_commit_json(const char* package, const char* token);
char* pdm_profile_service_action_json(std::size_t id, const char* action);
char* pdm_dkms_rebuild_json();
char* pdm_profiles_json(const char* category);
char* pdm_operation_plan_json(const char* action, std::uint32_t id);
char* pdm_operation_commit_json(const char* action, std::uint32_t id, const char* token);
char* pdm_backup_create_json();
char* pdm_backup_list_json();
char* pdm_backup_action_json(const char* action, const char* path);
char* pdm_backup_plan_json(const char* path);
char* pdm_backup_restore_commit_json(const char* path, const char* token);
void pdm_free_string(char* value);
}
