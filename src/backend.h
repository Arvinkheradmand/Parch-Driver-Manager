#pragma once
#include <cstdint>
extern "C" {
char* pdm_snapshot_json();
char* pdm_profiles_json(const char* category);
char* pdm_operation_json(const char* action, std::uint32_t id);
char* pdm_backup_create_json();
char* pdm_backup_list_json();
char* pdm_backup_action_json(const char* action, const char* path);
char* pdm_nvidia_repair_json();
void pdm_free_string(char* value);
void pdm_invalidate_hardware_cache(void);
}
