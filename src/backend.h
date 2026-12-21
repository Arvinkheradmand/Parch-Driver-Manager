#pragma once
#include <cstdint>
extern "C" {
char* pdm_snapshot_json();
char* pdm_database_status_json();
char* pdm_database_refresh_json(std::uint8_t force);
char* pdm_device_database_status_json();
char* pdm_device_database_refresh_json(std::uint8_t force);
char* pdm_profiles_json(const char* category);
char* pdm_operation_json(const char* action, std::uint32_t id);
char* pdm_operation_plan_json(const char* action, std::uint32_t id);
char* pdm_backup_create_json();
char* pdm_backup_list_json();
char* pdm_backup_action_json(const char* action, const char* path);
void pdm_free_string(char* value);
}
