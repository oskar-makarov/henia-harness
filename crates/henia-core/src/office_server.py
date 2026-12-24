#!/usr/bin/env python3
"""Protected browser transport for a workspace runtime; no SSH or shared terminal takeover."""
import argparse
from collections import deque
import hmac
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import re
import secrets
import selectors
import signal
import socket
import stat
import subprocess
import sys
import threading
import time
from urllib.parse import parse_qs, urlencode, urlsplit

from office_bridge import Bridge, MAX_REQUEST

SEMVER = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", re.ASCII)
TRACE = re.compile(r"(?:[0-9a-fA-F]{32}|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})", re.ASCII)
DIAGNOSTICS_LIMIT = 2 * 1024 * 1024


def version(value):
    if (not isinstance(value, str) or len(value) > 64 or SEMVER.fullmatch(value) is None
            or value.endswith((".", "-", "+"))):
        return False
    release, _, build = value.partition("+")
    _, _, prerelease = release.partition("-")
    return all(len(part) <= 6 for part in release.split("-", 1)[0].split(".")) and (not build or all(part for part in build.split("."))) and (not prerelease or all(
        part and (not part.isdigit() or len(part) == 1 or not part.startswith("0")) for part in prerelease.split(".")))


def integer(value, maximum=9007199254740991):
    return type(value) is int and 0 <= value <= maximum


def core_target(address):
    return isinstance(address, tuple) and len(address) == 2 and address[0] == "127.0.0.1" and integer(address[1], 65535) and address[1] > 0


# Статический snapshot parent diagnostics/schema.json. Никакого remote include.
# SHA256: 4282de55d0f388fec33c35c83131a08797ad6aa5b872945f4b279365666c9451
DIAGNOSTIC_SCHEMA = json.loads("{\n  \"schema\": 1,\n  \"max_bytes\": 2097152,\n  \"max_records\": 4096,\n  \"max_record_bytes\": 1024,\n  \"max_sources\": 2,\n  \"record_fields\": [\n    \"schema\",\n    \"ts_ms\",\n    \"pid\",\n    \"core_version\",\n    \"ordinal\",\n    \"area\",\n    \"action\",\n    \"phase\",\n    \"code\",\n    \"name\",\n    \"op_id\",\n    \"session_id\",\n    \"elapsed_ms\",\n    \"dropped\",\n    \"ui\",\n    \"connection_id\",\n    \"request_id\",\n    \"bytes\",\n    \"tcp_bytes\",\n    \"context_id\",\n    \"http_status\",\n    \"os_error\",\n    \"exit_code\",\n    \"process_id\",\n    \"close_code\",\n    \"up_bytes\",\n    \"down_bytes\"\n  ],\n  \"record_required\": [\n    \"schema\",\n    \"ts_ms\",\n    \"pid\",\n    \"core_version\",\n    \"ordinal\",\n    \"area\",\n    \"action\",\n    \"phase\"\n  ],\n  \"record_optional_by_area\": {\n    \"proxy\": [\n      \"core_version\"\n    ]\n  },\n  \"actions\": {\n    \"native\": [\n      \"start\",\n      \"shutdown\"\n    ],\n    \"startup\": [\n      \"core\",\n      \"database\",\n      \"sessions\",\n      \"services\",\n      \"server\",\n      \"connect\",\n      \"load\",\n      \"ready\",\n      \"failure\"\n    ],\n    \"core\": [\n      \"command\",\n      \"event\",\n      \"shutdown\"\n    ],\n    \"ui\": [\n      \"entry\"\n    ],\n    \"diagnostics\": [\n      \"dropped\"\n    ],\n    \"wire\": [\n      \"receive\",\n      \"handler\",\n      \"serialize\",\n      \"send\"\n    ],\n    \"proxy\": [\n      \"connect\",\n      \"forward\",\n      \"close\",\n      \"request\",\n      \"auth\",\n      \"upstream\",\n      \"handshake\",\n      \"upgrade\"\n    ],\n    \"office_update\": [\n      \"idle\",\n      \"checking\",\n      \"current\",\n      \"staged\",\n      \"deferred\",\n      \"updated\",\n      \"unsupported\",\n      \"error\",\n      \"client_build\",\n      \"manifest_request\",\n      \"manifest_body\",\n      \"signature_request\",\n      \"signature_body\",\n      \"signature_verify\",\n      \"remote_probe\",\n      \"remote_program\",\n      \"remote_start\",\n      \"remote_result\",\n      \"projects_before\",\n      \"project_create\",\n      \"project_verify\",\n      \"terminal_open\",\n      \"terminal_wait\",\n      \"terminal_send\",\n      \"terminal_result\",\n      \"cleanup\",\n      \"tmux\",\n      \"python_spawn\",\n      \"python_exit\",\n      \"json_parse\",\n      \"result\",\n      \"cfg\",\n      \"pending\",\n      \"download_open\",\n      \"download_read\",\n      \"download_write\",\n      \"download_hash\",\n      \"stage\",\n      \"publish\"\n    ],\n    \"workspace\": [\n      \"sessions\",\n      \"queue\",\n      \"list\",\n      \"records\",\n      \"status\",\n      \"exists\",\n      \"git_admin\",\n      \"git_status\",\n      \"git_diff\",\n      \"git_names\",\n      \"git_other\",\n      \"git_spawn\",\n      \"git_wait\"\n    ],\n    \"office_runtime\": [\n      \"open\",\n      \"profile\",\n      \"credentials\",\n      \"browser_open\",\n      \"policy\",\n      \"policy_http\",\n      \"track\",\n      \"cdp_prepare\",\n      \"cdp_websocket\",\n      \"active_check\",\n      \"close_failed_open\",\n      \"websocket\",\n      \"websocket_close\"\n    ]\n  },\n  \"phases\": [\n    \"begin\",\n    \"end\",\n    \"state\"\n  ],\n  \"codes\": [\n    \"ok\",\n    \"error\",\n    \"future_dropped\",\n    \"io\",\n    \"timeout\",\n    \"connection_lost\",\n    \"aborted\",\n    \"policy\",\n    \"other\",\n    \"closed\",\n    \"overflow\",\n    \"cleanup_required\",\n    \"release_unavailable\",\n    \"signature\",\n    \"network\",\n    \"config_missing\",\n    \"legacy_running\",\n    \"busy\",\n    \"ambiguous\",\n    \"download\",\n    \"compatibility\",\n    \"readiness\",\n    \"identity\",\n    \"cancelled\",\n    \"running\",\n    \"difference\",\n    \"process_exit\",\n    \"unavailable\",\n    \"net_timeout\",\n    \"net_connect\",\n    \"net_body\",\n    \"net_decode\",\n    \"net_request\",\n    \"size_limit\",\n    \"http_status\",\n    \"ws_timeout\",\n    \"ws_error\",\n    \"ws_closed\",\n    \"channel_changed\",\n    \"socket_capacity\",\n    \"cdp_transport\",\n    \"cdp_closed\",\n    \"permission_denied\",\n    \"not_found\",\n    \"lock_busy\",\n    \"git_safe_directory\",\n    \"git_not_repository\",\n    \"credential_missing\",\n    \"json\",\n    \"remote_error\",\n    \"unsafe_private_file\",\n    \"unsafe_owner\",\n    \"invalid_python\",\n    \"invalid_directory\",\n    \"port_probe_failed\",\n    \"invalid_path\",\n    \"symlink_path\",\n    \"invalid_file\",\n    \"file_changed\",\n    \"invalid_config\",\n    \"origin_mismatch\",\n    \"port_mismatch\",\n    \"invalid_bind\",\n    \"path_outside_root\",\n    \"installed_path_mismatch\",\n    \"token_outside_base\",\n    \"invalid_hash\",\n    \"hash_mismatch\",\n    \"invalid_pid\",\n    \"update_recovery_unavailable\",\n    \"update_recovery_required\",\n    \"config_changed\",\n    \"listener_ambiguous\",\n    \"spawn_failed\",\n    \"start_failed\",\n    \"unsafe_update_file\",\n    \"update_file_changed\",\n    \"update_write_failed\",\n    \"invalid_trusted_descriptor\",\n    \"incompatible_schema_policy\",\n    \"invalid_stage\",\n    \"unsafe_stage\",\n    \"update_lock_changed\",\n    \"stage_capacity\",\n    \"invalid_pending_update\",\n    \"update_cleanup_required\",\n    \"invalid_archive\",\n    \"member_mismatch\",\n    \"asset_mismatch\",\n    \"invalid_backup\",\n    \"backup_mismatch\",\n    \"invalid_journal\",\n    \"incompatible_old_core\",\n    \"rollback_tuple_mismatch\",\n    \"download_redirect\",\n    \"invalid_update_metadata\",\n    \"download_identity_changed\",\n    \"download_cache_full\",\n    \"download_cache_ambiguous\",\n    \"pending_stage_changed\",\n    \"pending_stage_missing\",\n    \"pending_manifest_changed\",\n    \"pending_downgrade\",\n    \"invalid_update_job\",\n    \"invalid_update_origin\",\n    \"download_owner_unavailable\",\n    \"download_status\",\n    \"download_timeout\",\n    \"download_size\",\n    \"download_write\",\n    \"download_digest\",\n    \"stage_failed\",\n    \"readiness_timeout\",\n    \"readiness_status\",\n    \"readiness_size\",\n    \"readiness_shape\",\n    \"invalid_rejected_update\",\n    \"api_http\",\n    \"api_network\",\n    \"api_json\",\n    \"terminal\",\n    \"result_invalid\",\n    \"cleanup_failed\",\n    \"tmux_failed\",\n    \"python_failed\",\n    \"python_timeout\",\n    \"json_invalid\",\n    \"program_size\",\n    \"http_error\",\n    \"url_timeout\",\n    \"url_os_error\",\n    \"url_error\",\n    \"os_error\",\n    \"tls_certificate\",\n    \"tls_error\",\n    \"dns_error\",\n    \"candidate_rejected\",\n    \"client_closed\",\n    \"core_closed\",\n    \"client_io\",\n    \"core_io\"\n  ],\n  \"names\": [\n    \"AcceptVisual\",\n    \"AddCardDecision\",\n    \"AddReviewComment\",\n    \"AgentSignInUpdated\",\n    \"AnswerQuestion\",\n    \"AppLogsUpdated\",\n    \"ApplyAttempt\",\n    \"ApplyCardSpread\",\n    \"ApplyImport\",\n    \"ApplyWorkspace\",\n    \"ArchiveSession\",\n    \"AttemptsUpdated\",\n    \"AutoDecided\",\n    \"BoardUpdated\",\n    \"BrowserFrame\",\n    \"BrowserInput\",\n    \"BrowserUpdated\",\n    \"BudgetNotice\",\n    \"CancelAgentSignIn\",\n    \"CancelQueued\",\n    \"CancelSchedule\",\n    \"CancelToolWait\",\n    \"CancelWait\",\n    \"CaptureBrowserReview\",\n    \"CaptureReview\",\n    \"CheckSpaceRuntimeUpdate\",\n    \"CheckSshHost\",\n    \"CleanOrphanWorkspaces\",\n    \"CleanSessionFootprint\",\n    \"CleanWorkspaceBuild\",\n    \"CloseSerial\",\n    \"CloseSpace\",\n    \"CloseSpaceRuntime\",\n    \"CompactSession\",\n    \"CompareUpdated\",\n    \"ConnectSpaceRuntime\",\n    \"ContextTrimmed\",\n    \"ContinueNow\",\n    \"ContinueOn\",\n    \"ConversationReset\",\n    \"CreateIsolatedSubsession\",\n    \"CreateProjectGroup\",\n    \"CreateSchedule\",\n    \"CreateSession\",\n    \"DeleteMcpServer\",\n    \"DeletePermissionRule\",\n    \"DeleteProjectGroup\",\n    \"DeletePromise\",\n    \"DeleteSecret\",\n    \"DeleteSession\",\n    \"DeleteSpace\",\n    \"DeleteWorkspace\",\n    \"DetectAgents\",\n    \"DisableMemory\",\n    \"DiscardAttempts\",\n    \"DownloadBrowser\",\n    \"EditMessage\",\n    \"EnableMemory\",\n    \"EngineHandoff\",\n    \"Error\",\n    \"EstimateCost\",\n    \"FixPullRequest\",\n    \"ForgetBrowserSite\",\n    \"ForgetRemote\",\n    \"ForkRemoteDevice\",\n    \"GateRan\",\n    \"GetAgentRegistry\",\n    \"GetAppInfo\",\n    \"GetAppLogs\",\n    \"GetAutoSettings\",\n    \"GetBoard\",\n    \"GetBranches\",\n    \"GetBrowser\",\n    \"GetBudget\",\n    \"GetBudgetPolicy\",\n    \"GetCompactionSettings\",\n    \"GetComputerUse\",\n    \"GetDelegationSettings\",\n    \"GetEngineSettings\",\n    \"GetGenerationSettings\",\n    \"GetHardware\",\n    \"GetHooks\",\n    \"GetKnowledge\",\n    \"GetLastRequest\",\n    \"GetLimitSettings\",\n    \"GetLimits\",\n    \"GetLimitsPanel\",\n    \"GetLook\",\n    \"GetMcpPrompt\",\n    \"GetMemory\",\n    \"GetModelCatalog\",\n    \"GetNetworkSettings\",\n    \"GetProjectCard\",\n    \"GetPromises\",\n    \"GetPullRequest\",\n    \"GetPushKey\",\n    \"GetQuality\",\n    \"GetRemote\",\n    \"GetRewindPreview\",\n    \"GetRoles\",\n    \"GetSandbox\",\n    \"GetScheduleHook\",\n    \"GetSession\",\n    \"GetSessionContent\",\n    \"GetSessionPage\",\n    \"GetSpaceRuntimeUpdate\",\n    \"GetSpaceSessionEvents\",\n    \"GetStyles\",\n    \"GetSubagentQueue\",\n    \"GetSystemPrompt\",\n    \"GetTelemetry\",\n    \"GetTelemetryPast\",\n    \"GetTelemetrySchema\",\n    \"GetTelemetrySent\",\n    \"GetToolCallModes\",\n    \"GetUsage\",\n    \"GetUsageSummary\",\n    \"GetWebSettings\",\n    \"GetWorkspaceDiff\",\n    \"GetWorkspaceSizes\",\n    \"HardwareUpdated\",\n    \"HistoryChanged\",\n    \"HistoryCompacted\",\n    \"HookRan\",\n    \"ImportInventory\",\n    \"InputCancelled\",\n    \"InputDelivered\",\n    \"InputQueued\",\n    \"InputSentNow\",\n    \"InputWithdrawn\",\n    \"InstallAgent\",\n    \"LimitsUpdated\",\n    \"ListAgentTypes\",\n    \"ListAttempts\",\n    \"ListBrowserSites\",\n    \"ListCompares\",\n    \"ListDevices\",\n    \"ListEngineTargets\",\n    \"ListMcpPrompts\",\n    \"ListMcpResources\",\n    \"ListMcpServers\",\n    \"ListMcpTools\",\n    \"ListMergeQueue\",\n    \"ListModels\",\n    \"ListOrphanProcesses\",\n    \"ListOrphanWorkspaces\",\n    \"ListPermissionRules\",\n    \"ListProcesses\",\n    \"ListProjectGroups\",\n    \"ListProviderPresets\",\n    \"ListProviders\",\n    \"ListRules\",\n    \"ListSchedules\",\n    \"ListSecrets\",\n    \"ListSerialPorts\",\n    \"ListSessionModels\",\n    \"ListSessions\",\n    \"ListSkills\",\n    \"ListSpaceSessions\",\n    \"ListSpaces\",\n    \"ListSshHosts\",\n    \"ListWorkspaces\",\n    \"LocalApp\",\n    \"McpLogin\",\n    \"McpLogout\",\n    \"McpServerIcon\",\n    \"McpServerUpdated\",\n    \"MemoryUpdated\",\n    \"MergeUpdated\",\n    \"MessageStarted\",\n    \"MoveSessionToGroup\",\n    \"MqttData\",\n    \"OpenExternalSession\",\n    \"OpenSerial\",\n    \"OpenSpace\",\n    \"OpenSpaceRuntime\",\n    \"OpenSpaceTerminal\",\n    \"PermissionRequested\",\n    \"PickCompare\",\n    \"PlanUpdated\",\n    \"PreparePullRequest\",\n    \"PrepareSupportDiagnostics\",\n    \"PreviewCardSpread\",\n    \"PreviewDeleteSession\",\n    \"PromoteSubagent\",\n    \"QuestionAsked\",\n    \"QuestionClosed\",\n    \"QueueMerge\",\n    \"ReadImage\",\n    \"ReadMcpResource\",\n    \"ReadMedia\",\n    \"ReasoningDelta\",\n    \"ReconnectMcpServer\",\n    \"ReconnectMemory\",\n    \"RecordTelemetryEvent\",\n    \"RefreshModels\",\n    \"RefreshSpace\",\n    \"RefreshSpaceProjects\",\n    \"ReleaseBoardClaim\",\n    \"RemoteDeviceConnected\",\n    \"RemoteUpdated\",\n    \"RemoveMerge\",\n    \"RemoveReviewComment\",\n    \"RenameProjectGroup\",\n    \"RenameSession\",\n    \"ReorderProjectGroups\",\n    \"ResetTelemetryId\",\n    \"ResizeSpaceTerminal\",\n    \"ResolveMerge\",\n    \"ResolvePermission\",\n    \"ResolveReviewComment\",\n    \"RetryMerge\",\n    \"RetryMessage\",\n    \"ReturnToEngine\",\n    \"ReviewAction\",\n    \"ReviewReady\",\n    \"ReviseAttempt\",\n    \"RevokeDevice\",\n    \"RevokeRemoteDevice\",\n    \"Rewind\",\n    \"RunScheduleNow\",\n    \"SaveAgentType\",\n    \"SaveAttachment\",\n    \"SaveCustomAgent\",\n    \"SaveHooks\",\n    \"SaveMcpServer\",\n    \"SaveProjectCard\",\n    \"SaveProvider\",\n    \"SaveQuality\",\n    \"SaveSecret\",\n    \"SaveSpace\",\n    \"ScheduleFired\",\n    \"ScheduleRemoved\",\n    \"ScheduleUpdated\",\n    \"SearchSessions\",\n    \"SendAgentSignInCode\",\n    \"SendMessage\",\n    \"SendNow\",\n    \"SendPullRequest\",\n    \"SendSupport\",\n    \"SerialData\",\n    \"SerialHistory\",\n    \"SessionUpdated\",\n    \"SetAgentOption\",\n    \"SetAutoMerge\",\n    \"SetAutoSettings\",\n    \"SetBasePrompt\",\n    \"SetBrowserControl\",\n    \"SetBrowserViewport\",\n    \"SetBudgetPolicy\",\n    \"SetCompactionSettings\",\n    \"SetComputerUse\",\n    \"SetDelegationSettings\",\n    \"SetEngineSettings\",\n    \"SetGenerationSettings\",\n    \"SetKnowledge\",\n    \"SetLimitSettings\",\n    \"SetLook\",\n    \"SetMemoryInPrompt\",\n    \"SetMemoryPrompt\",\n    \"SetModel\",\n    \"SetModelsEnabled\",\n    \"SetNetworkSettings\",\n    \"SetPermissionMode\",\n    \"SetProjectGroupCollapsed\",\n    \"SetPushSubscription\",\n    \"SetRemote\",\n    \"SetRemoteRecoveryKey\",\n    \"SetRoles\",\n    \"SetRuleEnabled\",\n    \"SetSandbox\",\n    \"SetSchedulePaused\",\n    \"SetSessionAutoContinue\",\n    \"SetSessionRoots\",\n    \"SetSessionScope\",\n    \"SetSessionStyle\",\n    \"SetSkillEnabled\",\n    \"SetSpaceViewport\",\n    \"SetStyles\",\n    \"SetTelemetryConsent\",\n    \"SetTelemetryContext\",\n    \"SetTelemetryPast\",\n    \"SetToolCallMode\",\n    \"SetWebSettings\",\n    \"SpaceCoreClosed\",\n    \"SpaceCoreMessage\",\n    \"SpaceCoreSend\",\n    \"SpaceEdit\",\n    \"SpaceFiles\",\n    \"SpaceFrame\",\n    \"SpaceInput\",\n    \"SpaceRuntimeUpdateChanged\",\n    \"SpaceTerminalClosed\",\n    \"SpaceTerminalData\",\n    \"SshServer\",\n    \"StartAgentSignIn\",\n    \"StartAttempts\",\n    \"StartBrowser\",\n    \"StartCompare\",\n    \"StartPairing\",\n    \"StartRemotePairing\",\n    \"StartResearch\",\n    \"Stop\",\n    \"StopAllHardware\",\n    \"StopBrowser\",\n    \"StopOrphanProcesses\",\n    \"StopProcess\",\n    \"SubmitReview\",\n    \"SwitchBranch\",\n    \"TaskNotice\",\n    \"TestProvider\",\n    \"TextDelta\",\n    \"ToolCallFinished\",\n    \"ToolCallOutput\",\n    \"ToolCallStarted\",\n    \"TrustProjectHooks\",\n    \"TrustVerifyFile\",\n    \"TurnFinished\",\n    \"TurnPaused\",\n    \"TurnResumed\",\n    \"UnarchiveSession\",\n    \"UndoDeleteSession\",\n    \"UpdateSchedule\",\n    \"UsageRecorded\",\n    \"UsageSummaryUpdated\",\n    \"WaitUpdated\",\n    \"WorkspacesChanged\",\n    \"WriteSerial\",\n    \"WriteSpaceTerminal\"\n  ],\n  \"record_numbers\": {\n    \"schema\": [\n      1,\n      1\n    ],\n    \"ts_ms\": [\n      0,\n      9007199254740991\n    ],\n    \"pid\": [\n      0,\n      4294967295\n    ],\n    \"ordinal\": [\n      0,\n      9007199254740991\n    ],\n    \"op_id\": [\n      0,\n      9007199254740991\n    ],\n    \"elapsed_ms\": [\n      0,\n      86400000\n    ],\n    \"dropped\": [\n      0,\n      9007199254740991\n    ],\n    \"request_id\": [\n      0,\n      4294967295\n    ],\n    \"bytes\": [\n      0,\n      268435456\n    ],\n    \"tcp_bytes\": [\n      0,\n      268435456\n    ],\n    \"http_status\": [\n      100,\n      599\n    ],\n    \"os_error\": [\n      0,\n      4294967295\n    ],\n    \"exit_code\": [\n      0,\n      4294967295\n    ],\n    \"process_id\": [\n      1,\n      4294967295\n    ],\n    \"close_code\": [\n      1000,\n      4999\n    ],\n    \"up_bytes\": [\n      0,\n      9007199254740991\n    ],\n    \"down_bytes\": [\n      0,\n      9007199254740991\n    ]\n  },\n  \"ui\": {\n    \"required\": [\n      \"area\",\n      \"action\",\n      \"phase\"\n    ],\n    \"enums\": {\n      \"area\": [\n        \"ui\",\n        \"startup\",\n        \"transport\",\n        \"office\"\n      ],\n      \"action\": [\n        \"start\",\n        \"ready\",\n        \"connect\",\n        \"open\",\n        \"close\",\n        \"request\",\n        \"response\",\n        \"abort\",\n        \"timeout\",\n        \"failure\",\n        \"retry\",\n        \"context\",\n        \"load\",\n        \"stage\",\n        \"click\",\n        \"change\",\n        \"navigation\",\n        \"shutdown\"\n      ],\n      \"phase\": [\n        \"begin\",\n        \"end\",\n        \"state\"\n      ],\n      \"scope\": [\n        \"desktop\",\n        \"office\",\n        \"quick\"\n      ],\n      \"operation\": [\n        \"other\",\n        \"office_open\",\n        \"office_refresh\",\n        \"office_runtime_open\",\n        \"office_core_send\",\n        \"office_history\",\n        \"session_list\",\n        \"session_read\"\n      ],\n      \"stage\": [\n        \"core\",\n        \"database\",\n        \"sessions\",\n        \"services\",\n        \"server\",\n        \"connect\",\n        \"load\",\n        \"ready\"\n      ],\n      \"code\": [\n        \"ok\",\n        \"error\",\n        \"timeout\",\n        \"connection_lost\",\n        \"auth\",\n        \"policy\",\n        \"script\",\n        \"io\",\n        \"protocol\",\n        \"aborted\",\n        \"other\"\n      ],\n      \"target\": [\n        \"button\",\n        \"input\",\n        \"textarea\",\n        \"select\",\n        \"link\",\n        \"other\"\n      ]\n    },\n    \"numbers\": {\n      \"request_id\": [\n        0,\n        4294967295\n      ],\n      \"elapsed_ms\": [\n        0,\n        86400000\n      ],\n      \"bytes\": [\n        0,\n        50331648\n      ],\n      \"close_code\": [\n        1000,\n        4999\n      ],\n      \"dropped\": [\n        0,\n        4294967295\n      ]\n    },\n    \"ids\": {\n      \"channel\": \"uuid\",\n      \"space_id\": \"hex32\",\n      \"connection_id\": \"uuid\"\n    }\n  }\n}\n")

TCP_WINDOW_BYTES = DIAGNOSTIC_SCHEMA["record_numbers"]["tcp_bytes"][1]


def add_forward_bytes(record, pending, sent):
    # Точные дельты socket.send, без saturation и потери остатка.
    pending += sent
    while pending >= TCP_WINDOW_BYTES:
        record("forward", "state", code="ok", tcp_bytes=TCP_WINDOW_BYTES)
        pending -= TCP_WINDOW_BYTES
    return pending


def metadata_record(value):
    rules = DIAGNOSTIC_SCHEMA
    if not isinstance(value, dict) or not isinstance(value.get("area"), str):
        return False
    required = set(rules["record_required"]) - set(rules["record_optional_by_area"].get(value["area"], []))
    if not required <= value.keys() or value.keys() - set(rules["record_fields"]):
        return False
    if value["action"] not in rules["actions"].get(value["area"], []) or value["phase"] not in rules["phases"]:
        return False
    def number(item, limits):
        return integer(item, min(9007199254740991, limits[1])) and item >= limits[0]
    def identity(item, kind):
        if not isinstance(item, str):
            return False
        if kind == "hex32":
            return re.fullmatch(r"[0-9a-fA-F]{32}", item, re.ASCII) is not None
        if kind == "uuid":
            return len(item) == 36 and TRACE.fullmatch(item) is not None
        return False
    for key, item in value.items():
        if key in ("area", "action", "phase"):
            continue
        if key == "core_version":
            valid = version(item)
        elif key in ("name", "code"):
            valid = isinstance(item, str) and item in rules["names" if key == "name" else "codes"]
        elif key in ("session_id", "connection_id", "context_id"):
            valid = identity(item, "hex32") or key in ("connection_id", "context_id") and identity(item, "uuid")
        elif key == "ui":
            ui = rules["ui"]
            valid = isinstance(item, dict) and set(ui["required"]) <= item.keys()
            if valid:
                for field, content in item.items():
                    if field in ui["enums"]:
                        valid = isinstance(content, str) and content in ui["enums"][field]
                    elif field in ui["numbers"]:
                        valid = number(content, ui["numbers"][field])
                    else:
                        valid = identity(content, ui["ids"].get(field))
                    if not valid:
                        break
        else:
            valid = key in rules["record_numbers"] and number(item, rules["record_numbers"][key])
        if not valid:
            return False
    if value["area"] == "ui" and "ui" not in value:
        return False
    return len(json.dumps(value, separators=(",", ":")).encode()) < rules["max_record_bytes"]


def core_get(address, token, path, timeout=2):
    """Только два endpoint на literal loopback, общий deadline включая slow headers."""
    if (not core_target(address) or path not in ("/runtime-info", "/diagnostics")
            or not isinstance(token, str) or not 32 <= len(token) <= 256 or not re.fullmatch(r"[A-Za-z0-9_-]+", token)):
        return None, None
    end = time.monotonic() + min(2, max(0, timeout))
    connection = http.client.HTTPConnection("127.0.0.1", address[1], timeout=max(.001, end - time.monotonic()))
    expired = threading.Event()
    owned_socket = response = None
    def abort():
        expired.set()
        # HTTP/1.0 / Connection:close переносит socket в HTTPResponse.fp.
        # Сохранить именно свой socket до getresponse; не закрывать buffered
        # response из timer thread, пока другой thread читает его.
        sock = owned_socket or connection.sock
        if sock is not None:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
    timer = threading.Timer(max(0, end - time.monotonic()), abort)
    timer.daemon = True
    timer.start()
    try:
        if expired.is_set() or time.monotonic() >= end:
            return None, None
        connection.request("GET", path, headers={"Authorization": "Bearer " + token, "Connection": "close"})
        owned_socket = connection.sock
        if expired.is_set() or time.monotonic() >= end:
            return None, None
        response = connection.getresponse()
        if response.status == 404:
            return 404, None
        if response.status != 200:
            return None, None
        size = response.getheader("Content-Length")
        if size is not None and (not size.isascii() or not size.isdigit() or int(size) > DIAGNOSTICS_LIMIT):
            return None, None
        raw = response.read(DIAGNOSTICS_LIMIT + 1)
        if expired.is_set() or time.monotonic() > end or len(raw) > DIAGNOSTICS_LIMIT:
            return None, None
        def distinct(pairs):
            result = {}
            for key, item in pairs:
                if key in result:
                    raise ValueError("duplicate_field")
                result[key] = item
            return result
        value = json.loads(raw, object_pairs_hook=distinct)
        if expired.is_set() or time.monotonic() > end:
            return None, None
        return 200, value
    except (OSError, ValueError, RecursionError, http.client.HTTPException):
        return None, None
    finally:
        timer.cancel()
        if response is not None:
            response.close()
        connection.close()
        timer.join(timeout=.1)


class ProxyJournal:
    """Один disk worker; forwarding не ждёт flush, rotation или shutdown."""
    FILES = ("proxy.jsonl", "proxy.1.jsonl", "proxy.2.jsonl", "proxy.3.jsonl")
    LIMIT = 1024 * 1024

    def __init__(self, data):
        self.queue = queue.Queue(maxsize=256)
        self.stop = threading.Event()
        self.failed = threading.Event()
        self.mutex = threading.Lock()
        self.dropped = self.pending = self.ordinal = 0
        self.fd = None
        self.thread = None
        try:
            self.folder = Path(data) / "diagnostics"
            self._directory(self.folder.parent)
            if not self.folder.exists():
                self.folder.mkdir(mode=0o700)
            self._directory(self.folder, private=True)
            for name in self.FILES:
                self._file(self.folder / name)
            self._open()
            self.thread = threading.Thread(target=self._work, name="henia-proxy-journal", daemon=True)
            self.thread.start()
        except (OSError, ValueError, RuntimeError):
            self.failed.set()
            if self.thread is not None and self.thread.ident is None:
                self.thread = None
            if self.fd is not None:
                os.close(self.fd)
                self.fd = None

    @staticmethod
    def _directory(path, private=False):
        if not path.is_absolute():
            raise ValueError("unsafe_journal")
        for index, component in enumerate((path, *path.parents)):
            info = component.lstat()
            if not stat.S_ISDIR(info.st_mode):
                raise ValueError("unsafe_journal")
            if os.name == "posix":
                sticky = index > 0 and str(component) in ("/tmp", "/var/tmp") and info.st_uid == 0 and info.st_mode & stat.S_ISVTX
                if not sticky and (info.st_uid not in (0, os.getuid()) or info.st_mode & 0o022):
                    raise ValueError("unsafe_journal")
                if index == 0 and (info.st_uid != os.getuid() or private and stat.S_IMODE(info.st_mode) != 0o700):
                    raise ValueError("unsafe_journal")

    @staticmethod
    def _file(path):
        try:
            info = path.lstat()
        except FileNotFoundError:
            return None
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > 1024 * 1024 or os.name == "posix"
                and (info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o600)):
            raise ValueError("unsafe_journal")
        return info

    def _open(self):
        self.fd = os.open(self.folder / self.FILES[0], os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0), 0o600)
        self._check_fd()

    def _check_fd(self):
        self._directory(self.folder, private=True)
        info = self._file(self.folder / self.FILES[0])
        actual = os.fstat(self.fd)
        if info is None or (actual.st_dev, actual.st_ino) != (info.st_dev, info.st_ino):
            raise ValueError("unsafe_journal")

    def record(self, action, phase, connection_id=None, code=None, tcp_bytes=None, elapsed_ms=None, core_version=None, http_status=None, os_error=None, up_bytes=None, down_bytes=None):
        if (action not in ("connect", "forward", "close", "request", "auth", "upstream", "handshake", "upgrade") or phase not in ("begin", "end", "state")
                or code is not None and code not in DIAGNOSTIC_SCHEMA["codes"]
                or connection_id is not None and (not isinstance(connection_id, str) or TRACE.fullmatch(connection_id) is None)
                or tcp_bytes is not None and not integer(tcp_bytes, DIAGNOSTIC_SCHEMA["record_numbers"]["tcp_bytes"][1])
                or elapsed_ms is not None and not integer(elapsed_ms, 86400000)
                or http_status is not None and (not integer(http_status, 599) or http_status < 100)
                or os_error is not None and not integer(os_error, 4294967295)
                or any(value is not None and not integer(value) for value in (up_bytes, down_bytes))
                or core_version is not None and not version(core_version)):
            return
        with self.mutex:
            if self.stop.is_set() or self.failed.is_set():
                self.dropped += 1
                self.pending += 1
                return
            record = {"schema": 1, "ts_ms": time.time_ns() // 1000000, "pid": os.getpid(),
                      "area": "proxy", "action": action, "phase": phase}
            for key, value in (("connection_id", connection_id), ("code", code), ("tcp_bytes", tcp_bytes), ("elapsed_ms", elapsed_ms), ("core_version", core_version), ("http_status", http_status), ("os_error", os_error), ("up_bytes", up_bytes), ("down_bytes", down_bytes)):
                if value is not None:
                    record[key] = value
            try:
                self.queue.put_nowait(record)
            except queue.Full:
                self.dropped += 1
                self.pending += 1

    def _line(self, record):
        self.ordinal += 1
        record["ordinal"] = self.ordinal
        raw = (json.dumps(record, separators=(",", ":")) + "\n").encode()
        if len(raw) > 1024:
            raise ValueError("record_limit")
        self._check_fd()
        if os.fstat(self.fd).st_size + len(raw) > self.LIMIT:
            for name in self.FILES:
                self._file(self.folder / name)
            os.close(self.fd)
            self.fd = None
            last = self.folder / self.FILES[-1]
            if last.exists():
                last.unlink()
            for index in range(2, -1, -1):
                source = self.folder / self.FILES[index]
                if source.exists():
                    os.replace(source, self.folder / self.FILES[index + 1])
            self._open()
        view = memoryview(raw)
        while view:
            count = os.write(self.fd, view)
            if count <= 0:
                raise OSError("journal_write")
            view = view[count:]

    def _work(self):
        unsaved = 0
        try:
            while not self.stop.is_set() or not self.queue.empty() or self.pending:
                with self.mutex:
                    lost, self.pending = self.pending, 0
                if lost:
                    self._line({"schema": 1, "ts_ms": time.time_ns() // 1000000, "pid": os.getpid(),
                        "ordinal": 0, "area": "proxy", "action": "close", "phase": "state", "code": "other", "dropped": lost})
                batch = []
                end = time.monotonic() + .1
                while len(batch) < 256:
                    try:
                        batch.append(self.queue.get(timeout=max(0, end - time.monotonic())))
                    except queue.Empty:
                        break
                    if self.stop.is_set() and self.queue.empty():
                        break
                unsaved = len(batch)
                for record in batch:
                    self._line(record)
                    unsaved -= 1
        except (OSError, ValueError):
            self.failed.set()
            with self.mutex:
                self.dropped += self.queue.qsize() + max(1, unsaved)
        finally:
            if self.fd is not None:
                os.close(self.fd)
                self.fd = None

    def close(self, timeout=2):
        self.stop.set()
        if self.thread is not None:
            self.thread.join(timeout=min(2, max(0, timeout)))
        return self.thread is None or not self.thread.is_alive()


class Runtime:
    def __init__(self, root, token, origin):
        self.root = Path(root).resolve(strict=True)
        self.token = token
        self.origin = origin
        self.events = deque(maxlen=512)
        self.sequence = 0
        self.changed = threading.Condition()
        self.core_lock = threading.Lock()
        self.policy_write_lock = threading.Lock()
        self.core = None
        self.core_address = None
        self.core_token = None
        self.core_info = {"status": "unavailable"}
        self.journal = None
        self.data_dir = None
        self.sockets = threading.BoundedSemaphore(4)
        self.bridge = Bridge(self.root, self.emit)

    def emit(self, value):
        with self.changed:
            self.sequence += 1
            self.events.append({"seq": self.sequence, **value})
            self.changed.notify_all()

    def authenticated(self, headers, websocket=False):
        if headers.get("Origin") not in (self.origin, None):
            return False
        if websocket:
            if headers.get("Origin") != self.origin:
                return False
            protocols = [s.strip() for s in headers.get("Sec-WebSocket-Protocol", "").split(",")]
            if "henia-office" not in protocols:
                return False
            given = next((p[5:] for p in protocols if p.startswith("auth.")), "")
        else:
            given = headers.get("Authorization", "").removeprefix("Bearer ")
        return len(given) <= 256 and hmac.compare_digest(given.encode(), self.token.encode())

    def start_core(self, request):
        with self.core_lock:
            if self.core is not None and self.core.poll() is None:
                return {"running": True}
            executable = self.bridge.path(request["executable"])
            if executable.name not in ("henia-core", "henia-core.exe") or not executable.is_file():
                raise ValueError("Choose the Henia core executable inside this workspace.")
            data = self.bridge.path(request["data_dir"])
            data.mkdir(parents=True, exist_ok=True)
            env = {**os.environ, "HENIA_DATA_DIR": str(data), "HENIA_BRIDGE_EXE": str(executable), "HENIA_BRIDGE_STDIO": "1", "HENIA_WORKSPACE_RULES_FILE": str(data / "workspace-rules.txt")}
            options = {"start_new_session": True} if os.name != "nt" else {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
            child = subprocess.Popen([str(executable), "serve", "--port", "0"], cwd=self.root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, **options)
            accepted = False
            try:
                startup = queue.Queue(maxsize=1)
                threading.Thread(target=lambda: startup.put(child.stdout.readline(8192)), daemon=True).start()
                line = json.loads(startup.get(timeout=30))
                port, token = line["port"], line["token"]
                if type(port) is not int or not 1 <= port <= 65535 or not isinstance(token, str) or len(token) < 32:
                    raise ValueError("Invalid runtime handshake.")
                self.core, self.core_address, self.core_token = child, ("127.0.0.1", port), token
                self.data_dir = data
                accepted = True
            except (ValueError, KeyError, queue.Empty):
                raise ValueError("The workspace runtime could not start.") from None
            finally:
                if not accepted:
                    try:
                        child.kill()
                    except OSError:
                        pass
                    try:
                        child.wait(timeout=5)
                    except (OSError, subprocess.TimeoutExpired):
                        print("Could not reap the workspace core after interrupted startup.", file=sys.stderr)
                    finally:
                        try:
                            child.stdout.close()
                        except OSError:
                            print("Could not close the workspace core startup pipe.", file=sys.stderr)
            self.core_info = {"status": "unavailable"}
            status, info = core_get(self.core_address, self.core_token, "/runtime-info")
            if status == 404:
                self.core_info = {"status": "unsupported"}
            elif (status == 200 and isinstance(info, dict) and set(info) == {"api", "version", "diagnostics"}
                    and type(info["api"]) is int and info["api"] == 1 and version(info["version"]) and info["diagnostics"] is True):
                self.core_info = info
            if self.journal is not None:
                self.journal.close()
            self.journal = ProxyJournal(data)
            return {"running": True}

    def dispatch(self, request):
        if request.get("op") in ("info", "runtime_info"):
            return dict(self.core_info)
        if request.get("op") == "diagnostics":
            unavailable = {"kind": "office", "status": "unavailable", "records": []}
            if self.core is None or self.core.poll() is not None or self.core_info.get("diagnostics") is not True:
                return unavailable
            status, value = core_get(self.core_address, self.core_token, "/diagnostics")
            if (status != 200 or not isinstance(value, dict) or not {"kind", "status", "records"} <= value.keys()
                    or value.keys() - {"kind", "status", "records", "version"} or value["kind"] != "office"
                    or value["status"] not in ("ready", "truncated", "unavailable")
                    or not isinstance(value["records"], list) or len(value["records"]) > DIAGNOSTIC_SCHEMA["max_records"]
                    or "version" in value and (not version(value["version"]) or value["version"] != self.core_info.get("version"))
                    or value["status"] == "unavailable" and value["records"]
                    or not all(metadata_record(record) for record in value["records"])):
                return unavailable
            return value
        if request.get("op") == "start_core":
            return self.start_core(request)
        if request.get("op") == "status":
            projects = []
            folder = self.root / "projects"
            if folder.is_dir():
                for path in sorted(folder.iterdir()):
                    if len(projects) >= 128:
                        break
                    if path.is_dir():
                        try:
                            resolved = self.bridge.path(str(path), directory=True)
                        except ValueError:
                            continue
                        projects.append({"id": path.name, "name": path.name, "path": str(resolved), "repo": None})
            return {"running": self.core is not None and self.core.poll() is None, "root": str(self.root), "projects": projects, "engines": self.bridge.discover()["cli"]}
        if request.get("op") == "set_policy":
            if self.data_dir is None:
                raise ValueError("Start the runtime first")
            policy = request.get("policy")
            if not isinstance(policy, dict):
                raise ValueError("Invalid workspace policy")
            main, demo, notes = (policy.get(k) or "" for k in ("production_branch", "demo_branch", "notes"))
            if not all(isinstance(s, str) for s in (main, demo, notes)) or len(main.encode()) > 120 or len(demo.encode()) > 120 or len(notes.encode()) > 15000:
                raise ValueError("Invalid workspace policy")
            text = "Execution environment: remote workspace, not the user's local computer.\n"
            if main:
                text += f"Production branch: {main}.\n"
            if demo:
                text += f"Demo branch: {demo}.\n"
            text += notes
            target = self.data_dir / "workspace-rules.txt"
            with self.policy_write_lock:
                temporary = target.with_suffix(f".{threading.get_ident()}.tmp")
                temporary.write_text(text, encoding="utf-8")
                temporary.replace(target)
            return {"saved": True, "trace_query": True}
        if request.get("op") == "events":
            after = request.get("after", 0)
            if not isinstance(after, int) or isinstance(after, bool) or after < 0:
                raise ValueError("Invalid event cursor.")
            with self.changed:
                found = [e for e in self.events if e["seq"] > after]
                return {"events": found, "next": self.sequence, "gap": bool(self.events and after and after < self.events[0]["seq"] - 1)}
        return self.bridge.dispatch(request)

    def close(self):
        self.bridge.close()
        with self.core_lock:
            if self.core is not None:
                if self.core.poll() is None:
                    try:
                        self.core.send_signal(signal.SIGINT if os.name != "nt" else signal.CTRL_BREAK_EVENT)
                        self.core.wait(timeout=8)
                    except (OSError, subprocess.TimeoutExpired):
                        self.core.kill()
                        self.core.wait(timeout=5)
                self.core.stdout.close()
                self.core = None
        if self.journal is not None:
            self.journal.close()
            self.journal = None


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, address, runtime):
        self.runtime = runtime
        self.monitor_core = False
        self.threads = threading.BoundedSemaphore(16)
        super().__init__(address, Handler)

    def service_actions(self):
        if self.monitor_core and self.runtime.core is not None and self.runtime.core.poll() is not None:
            raise RuntimeError("The workspace core exited unexpectedly.")

    def process_request(self, request, address):
        if not self.threads.acquire(blocking=False):
            request.close()
            return
        try:
            super().process_request(request, address)
        except Exception:
            self.threads.release()
            raise

    def process_request_thread(self, request, address):
        try:
            super().process_request_thread(request, address)
        finally:
            self.threads.release()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass  # Requests may carry authentication; keep them out of service logs.

    def setup(self):
        super().setup()
        self.connection.settimeout(15)

    def answer(self, status, value):
        data = json.dumps(value, ensure_ascii=True, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        if self.headers.get("Origin") == self.server.runtime.origin:
            self.send_header("Access-Control-Allow-Origin", self.server.runtime.origin)
            self.send_header("Vary", "Origin")
        self.end_headers()
        self.wfile.write(data)

    def do_OPTIONS(self):
        if self.headers.get("Origin") != self.server.runtime.origin:
            return self.answer(403, {"error": "Origin refused"})
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", self.server.runtime.origin)
        self.send_header("Access-Control-Allow-Methods", "POST, GET, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Authorization, Content-Type")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        if self.path in ("/", "/health"):
            return self.answer(200, {"service": "henia-office", "protected": True, "version": 1})
        runtime = self.server.runtime
        connection_id = secrets.token_hex(16)
        core_version = runtime.core_info.get("version")
        def record(action, phase, **values):
            if runtime.journal is not None:
                runtime.journal.record(action, phase, connection_id, core_version=core_version, **values)
        record("request", "begin", code="running")
        parsed = urlsplit(self.path)
        if parsed.scheme or parsed.netloc or parsed.fragment or parsed.path != "/core" or self.headers.get("Upgrade", "").lower() != "websocket":
            record("request", "end", code="not_found", http_status=404)
            return self.answer(404, {"error": "Not found"})
        try:
            query = parse_qs(parsed.query, keep_blank_values=True, strict_parsing=True, max_num_fields=2)
            if query and (set(query) != {"trace"} or len(query["trace"]) != 1 or TRACE.fullmatch(query["trace"][0]) is None):
                raise ValueError("invalid_trace")
        except ValueError:
            record("request", "end", code="identity", http_status=400)
            return self.answer(400, {"error": "Invalid trace"})
        record("auth", "begin", code="running")
        if not runtime.authenticated(self.headers, websocket=True):
            record("auth", "end", code="permission_denied", http_status=403)
            record("request", "end", code="permission_denied", http_status=403)
            return self.answer(403, {"error": "Unauthorized"})
        connection_id = query.get("trace", [connection_id])[0]
        core_version = runtime.core_info.get("version")
        record("auth", "end", code="ok")
        if runtime.core is None or runtime.core.poll() is not None:
            record("request", "end", code="unavailable", http_status=503)
            return self.answer(503, {"error": "Start the runtime first"})
        if not core_target(runtime.core_address):
            record("request", "end", code="unavailable", http_status=503)
            return self.answer(503, {"error": "Runtime unavailable"})
        if not runtime.sockets.acquire(blocking=False):
            record("request", "end", code="busy", http_status=429)
            return self.answer(429, {"error": "Too many runtime connections"})
        upstream = None
        started, tcp_bytes, code = time.monotonic(), 0, "connection_lost"
        diagnostic_stage, os_error = "upstream", None
        # For the journal: which side the forwarding ended on, and what went each way
        # (up: browser to core). "Sent but not delivered" is told apart by these.
        side, up_bytes, down_bytes = None, 0, 0
        headers = b""
        def handshake_status():
            end = headers.find(b"\r\n")
            if end >= 0:
                status = re.fullmatch(rb"HTTP/1\.[01] ([1-5][0-9]{2})(?: [\x20-\x7e]*)?", headers[:end])
                if status is not None:
                    return int(status[1])
            return None
        def record_failure(code, os_error):
            if diagnostic_stage == "upstream":
                record("upstream", "end", code=code, os_error=os_error)
            elif diagnostic_stage == "handshake":
                record("handshake", "end", code=code, os_error=os_error, http_status=handshake_status())
            elif diagnostic_stage == "upgrade":
                record("upgrade", "end", code=code, os_error=os_error)
            if diagnostic_stage != "forward":
                record("connect", "end", code=code, os_error=os_error)
                record("request", "end", code=code, os_error=os_error)
        record("connect", "begin")
        try:
            record("upstream", "begin", code="running")
            upstream = socket.create_connection(runtime.core_address, timeout=10)
            record("upstream", "end", code="ok")
            diagnostic_stage = "handshake"
            record("handshake", "begin", code="running")
            # The internal core token never reaches the browser or public request URL.
            core_query = urlencode({"token": runtime.core_token, "trace": connection_id})
            request = (f"GET /ws?{core_query} HTTP/1.1\r\nHost: 127.0.0.1:{runtime.core_address[1]}\r\n"
                       f"Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: {self.headers.get('Sec-WebSocket-Key', '')}\r\nSec-WebSocket-Version: 13\r\n\r\n")
            upstream.sendall(request.encode("ascii"))
            # Browsers require an offered subprotocol to be selected. Keep the
            # authorization subprotocol private to this edge, never echo it.
            headers = b""
            while not headers.endswith(b"\r\n\r\n") and len(headers) < 16384:
                byte = upstream.recv(1)
                if not byte:
                    code = "error"
                    record("handshake", "end", code="error", http_status=handshake_status())
                    record("connect", "end", code="error", http_status=502)
                    record("request", "end", code="error", http_status=502)
                    return self.answer(502, {"error": "Runtime handshake failed"})
                headers += byte
            if not headers.startswith(b"HTTP/1.1 101 ") or not headers.endswith(b"\r\n\r\n"):
                code = "error"
                record("handshake", "end", code="error", http_status=handshake_status())
                record("connect", "end", code="error", http_status=502)
                record("request", "end", code="error", http_status=502)
                return self.answer(502, {"error": "Runtime handshake failed"})
            record("handshake", "end", code="ok", http_status=101)
            diagnostic_stage = "upgrade"
            record("upgrade", "begin", code="running")
            self.connection.sendall(headers[:-2] + b"Sec-WebSocket-Protocol: henia-office\r\n\r\n")
            self.connection.settimeout(None)
            upstream.settimeout(None)
            self.wfile.flush()
            record("upgrade", "end", code="ok", http_status=101)
            record("connect", "end", code="ok", http_status=101, elapsed_ms=min(86400000, int((time.monotonic() - started) * 1000)))
            record("request", "end", code="ok", http_status=101)
            diagnostic_stage = "forward"
            # Only this authenticated socket is relayed, with bounded buffers and TCP backpressure.
            with selectors.DefaultSelector() as selector:
                selector.register(self.connection, selectors.EVENT_READ, upstream)
                selector.register(upstream, selectors.EVENT_READ, self.connection)
                while True:
                    for key, _ in selector.select(timeout=10):
                        source, target = ("client", "core") if key.fileobj is self.connection else ("core", "client")
                        side = source
                        data = key.fileobj.recv(65536)
                        if not data:
                            code = source + "_closed"
                            return
                        view = memoryview(data)
                        side = target
                        while view:
                            sent = key.data.send(view)
                            if sent <= 0:
                                code = target + "_closed"
                                return
                            if source == "client":
                                up_bytes += sent
                            else:
                                down_bytes += sent
                            tcp_bytes = add_forward_bytes(record, tcp_bytes, sent)
                            view = view[sent:]
                    if runtime.core.poll() is not None:
                        code = "process_exit"
                        return
        except TimeoutError as error:
            code = "timeout"
            os_error = error.errno if integer(error.errno, 4294967295) else None
            record_failure(code, os_error)
        except (OSError, ValueError) as error:
            code = side + "_io" if side is not None else "io"
            if isinstance(error, OSError):
                os_error = error.errno if integer(error.errno, 4294967295) else None
            record_failure(code, os_error)
        finally:
            record("forward", "end", code=code, tcp_bytes=tcp_bytes, os_error=os_error)
            record("close", "state", code=code, os_error=os_error, elapsed_ms=min(86400000, int((time.monotonic() - started) * 1000)),
                   up_bytes=up_bytes, down_bytes=down_bytes)
            self.close_connection = True
            if upstream is not None:
                upstream.close()
            runtime.sockets.release()

    def do_POST(self):
        runtime = self.server.runtime
        if not runtime.authenticated(self.headers):
            self.close_connection = True
            return self.answer(403, {"error": "Unauthorized"})
        if self.path != "/rpc":
            return self.answer(404, {"error": "Not found"})
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 < length <= MAX_REQUEST:
                self.close_connection = True
                return self.answer(413, {"error": "Request too large"})
            request = json.loads(self.rfile.read(length))
            if not isinstance(request, dict):
                raise ValueError("Request must be an object")
            result = runtime.dispatch(request)
            return self.answer(200, {"result": result})
        except (ValueError, KeyError, TypeError, OSError, RuntimeError) as error:
            return self.answer(400, {"error": str(error) if isinstance(error, ValueError) else type(error).__name__})


def read_token(root, path):
    token_path = Path(path).resolve()
    token_path.relative_to(root)
    token_path.parent.mkdir(parents=True, exist_ok=True)
    try:
        fd = os.open(token_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        info = token_path.lstat()
        if not stat.S_ISREG(info.st_mode):
            raise ValueError("Token file must be a regular file")
    else:
        with os.fdopen(fd, "w") as file:
            file.write(secrets.token_urlsafe(32))
    token = token_path.read_text().strip()
    if not 40 <= len(token) <= 128 or not all(c.isalnum() or c in "-_" for c in token):
        raise ValueError("Invalid runtime token file")
    if os.name != "nt":
        os.chmod(token_path, 0o600)
    return token


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", required=True)
    parser.add_argument("--token-file", required=True)
    parser.add_argument("--origin", required=True)
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=41871)
    parser.add_argument("--core")
    parser.add_argument("--data-dir")
    args = parser.parse_args()
    root = Path(args.root).resolve(strict=True)
    parsed = urlsplit(args.origin)
    if parsed.scheme not in ("http", "https") or parsed.username or parsed.password or parsed.path or parsed.query or parsed.fragment:
        parser.error("origin must be an HTTP(S) origin without credentials or a path")
    runtime = Runtime(root, read_token(root, args.token_file), args.origin)
    if bool(args.core) != bool(args.data_dir):
        parser.error("--core and --data-dir must be supplied together")
    server = Server((args.bind, args.port), runtime)
    def stop(signum, frame):
        raise KeyboardInterrupt
    signal.signal(signal.SIGTERM, stop)
    try:
        if args.core:
            runtime.start_core({"executable": args.core, "data_dir": args.data_dir})
            server.monitor_core = True
        print(json.dumps({"port": server.server_address[1], "protected": True}), flush=True)
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        runtime.close()


if __name__ == "__main__":
    main()
