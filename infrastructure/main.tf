# ─────────────────────────────────────────────────────────────────────────────
# itinerary-app infrastructure (Azure Container Apps, Consumption plan).
#
# Self-contained: its own resource group, Key Vault, Storage File Share (for
# durable /data/local_db.json + /data/itinerary.enc.json across min_replicas=0),
# and Container Apps Environment. Does NOT touch MyPortfolioSite or Agora.
# ─────────────────────────────────────────────────────────────────────────────

resource "random_string" "suffix" {
  length  = 6
  lower   = true
  upper   = false
  numeric = true
  special = false
}

locals {
  base        = "${var.project}-${var.environment}"
  base_nodash = replace(var.project, "-", "")
  tags = {
    project     = var.project
    environment = var.environment
    managed_by  = "terraform"
  }
}

resource "azurerm_resource_group" "main" {
  name     = var.resource_group_name
  location = var.location
  tags     = local.tags
}

resource "azurerm_log_analytics_workspace" "main" {
  name                = "log-${local.base}"
  location            = azurerm_resource_group.main.location
  resource_group_name = azurerm_resource_group.main.name
  sku                 = "PerGB2018"
  retention_in_days   = 30
  tags                = local.tags
}

# ── Durable Storage (/data mount for local_db.json & itinerary.enc.json) ──────
resource "azurerm_storage_account" "data" {
  name                     = "st${local.base_nodash}${random_string.suffix.result}"
  resource_group_name      = azurerm_resource_group.main.name
  location                 = azurerm_resource_group.main.location
  account_tier             = "Standard"
  account_replication_type = "LRS"
  min_tls_version          = "TLS1_2"
  tags                     = local.tags
}

resource "azurerm_storage_share" "data" {
  name               = "itinerarydata"
  storage_account_id = azurerm_storage_account.data.id
  quota              = 1 # 1 GiB (billed only for actual KB used; pennies/month)
}

# ── Identity + Key Vault ──────────────────────────────────────────────────────
resource "azurerm_user_assigned_identity" "app" {
  name                = "id-${local.base}"
  resource_group_name = azurerm_resource_group.main.name
  location            = azurerm_resource_group.main.location
  tags                = local.tags
}

resource "azurerm_key_vault" "main" {
  name                       = "kv${local.base_nodash}${random_string.suffix.result}"
  location                   = azurerm_resource_group.main.location
  resource_group_name        = azurerm_resource_group.main.name
  tenant_id                  = data.azurerm_client_config.current.tenant_id
  sku_name                   = "standard"
  rbac_authorization_enabled = true
  tags                       = local.tags
}

resource "azurerm_role_assignment" "kv_secrets_user" {
  scope                = azurerm_key_vault.main.id
  role_definition_name = "Key Vault Secrets User"
  principal_id         = azurerm_user_assigned_identity.app.principal_id
}

resource "azurerm_role_assignment" "kv_deployer" {
  scope                = azurerm_key_vault.main.id
  role_definition_name = "Key Vault Secrets Officer"
  principal_id         = data.azurerm_client_config.current.object_id
}

# The Mailgun API key is not stored here: it lives once in the shared vault
# (shared-infra repo), which grants this app's identity Key Vault Secrets User,
# so rotating it there covers every app. The webhook signing key is this app's
# own and stays here.
resource "azurerm_key_vault_secret" "mailgun_webhook" {
  name         = "mailgun-webhook-signing-key"
  value        = var.mailgun_webhook_signing_key
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

resource "azurerm_key_vault_secret" "gemini" {
  name         = "gemini-api-key"
  value        = var.gemini_api_key
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

resource "azurerm_key_vault_secret" "jwt" {
  name         = "jwt-secret"
  value        = var.jwt_secret
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

resource "azurerm_key_vault_secret" "passphrase" {
  name         = "viewer-passphrase"
  value        = var.viewer_passphrase
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

resource "azurerm_key_vault_secret" "cron" {
  name         = "cron-secret"
  value        = var.cron_secret
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

resource "azurerm_key_vault_secret" "vapid_private" {
  count        = var.vapid_private_key != "" ? 1 : 0
  name         = "vapid-private-key"
  value        = var.vapid_private_key
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

resource "azurerm_key_vault_secret" "ghcr_token" {
  count        = var.ghcr_token != "" ? 1 : 0
  name         = "ghcr-token"
  value        = var.ghcr_token
  key_vault_id = azurerm_key_vault.main.id
  depends_on   = [azurerm_role_assignment.kv_deployer]
}

# ── Container Apps Environment + Storage Mount ────────────────────────────────
resource "azurerm_container_app_environment" "main" {
  name                       = "cae-${local.base}"
  location                   = azurerm_resource_group.main.location
  resource_group_name        = azurerm_resource_group.main.name
  log_analytics_workspace_id = azurerm_log_analytics_workspace.main.id
  tags                       = local.tags

  # Azure gave this environment the built-in Consumption workload profile.
  # Declared here so Terraform stops planning to remove it from the live app.
  workload_profile {
    name                  = "Consumption"
    workload_profile_type = "Consumption"
  }
}

resource "azurerm_container_app_environment_storage" "data" {
  name                         = "itinerary-data"
  container_app_environment_id = azurerm_container_app_environment.main.id
  account_name                 = azurerm_storage_account.data.name
  share_name                   = azurerm_storage_share.data.name
  access_key                   = azurerm_storage_account.data.primary_access_key
  access_mode                  = "ReadWrite"
}

# ── Container App (Consumption plan, scale-to-zero $0 free grant) ─────────────
resource "azurerm_container_app" "main" {
  name                         = "ca-${local.base}"
  container_app_environment_id = azurerm_container_app_environment.main.id
  resource_group_name          = azurerm_resource_group.main.name
  revision_mode                = "Single"
  workload_profile_name        = "Consumption"
  tags                         = local.tags

  identity {
    type         = "UserAssigned"
    identity_ids = [azurerm_user_assigned_identity.app.id]
  }

  dynamic "registry" {
    for_each = var.ghcr_token != "" && var.ghcr_username != "" ? [1] : []
    content {
      server               = "ghcr.io"
      username             = var.ghcr_username
      password_secret_name = "ghcr-token"
    }
  }

  secret {
    name                = "mailgun-api-key"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = var.mailgun_api_key_secret_id
  }
  secret {
    name                = "mailgun-webhook-signing-key"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = azurerm_key_vault_secret.mailgun_webhook.versionless_id
  }
  secret {
    name                = "gemini-api-key"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = azurerm_key_vault_secret.gemini.versionless_id
  }
  secret {
    name                = "jwt-secret"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = azurerm_key_vault_secret.jwt.versionless_id
  }
  secret {
    name                = "viewer-passphrase"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = azurerm_key_vault_secret.passphrase.versionless_id
  }
  secret {
    name                = "cron-secret"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = azurerm_key_vault_secret.cron.versionless_id
  }
  secret {
    name                = "google-maps-api-key"
    identity            = azurerm_user_assigned_identity.app.id
    key_vault_secret_id = "${azurerm_key_vault.main.vault_uri}secrets/google-maps-api-key"
  }
  dynamic "secret" {
    for_each = var.vapid_private_key != "" ? [1] : []
    content {
      name                = "vapid-private-key"
      identity            = azurerm_user_assigned_identity.app.id
      key_vault_secret_id = azurerm_key_vault_secret.vapid_private[0].versionless_id
    }
  }
  dynamic "secret" {
    for_each = var.ghcr_token != "" ? [1] : []
    content {
      name                = "ghcr-token"
      identity            = azurerm_user_assigned_identity.app.id
      key_vault_secret_id = azurerm_key_vault_secret.ghcr_token[0].versionless_id
    }
  }

  ingress {
    external_enabled = true
    target_port      = 8080
    transport        = "auto"
    traffic_weight {
      latest_revision = true
      percentage      = 100
    }
  }

  template {
    min_replicas = 1 # stay warm so Mailgun 10s webhooks, push notifications, and background backups never hit cold-start timeouts
    max_replicas = 1

    volume {
      name         = "data"
      storage_name = azurerm_container_app_environment_storage.data.name
      storage_type = "AzureFile"
    }

    container {
      name   = "itinerary"
      image  = var.container_image
      cpu    = var.cpu
      memory = var.memory

      volume_mounts {
        name = "data"
        path = "/data"
      }

      env {
        name  = "PORT"
        value = "8080"
      }
      env {
        name  = "LOCAL_DEV"
        value = "false"
      }
      env {
        name  = "ITINERARY_DB_PATH"
        value = "/data/local_db.json"
      }
      env {
        name  = "ITINERARY_PUBLISH_PATH"
        value = "/data/itinerary.enc.json"
      }
      env {
        name  = "BACKUP_DIR"
        value = "/data/backups"
      }
      env {
        name  = "PUBLIC_APP_URL"
        value = var.public_app_url
      }
      env {
        name  = "ADMIN_EMAILS"
        value = var.admin_emails
      }
      env {
        name  = "ITINERARY_TRAVELER_NAME"
        value = var.traveler_name
      }
      env {
        name  = "GEMINI_MODEL"
        value = var.gemini_model
      }
      env {
        name  = "MAILGUN_DOMAIN"
        value = var.mailgun_domain
      }
      env {
        name  = "VAPID_PUBLIC_KEY"
        value = var.vapid_public_key
      }
      env {
        name  = "VAPID_SUBJECT"
        value = var.vapid_subject
      }
      env {
        name        = "MAILGUN_API_KEY"
        secret_name = "mailgun-api-key"
      }
      env {
        name        = "MAILGUN_WEBHOOK_SIGNING_KEY"
        secret_name = "mailgun-webhook-signing-key"
      }
      env {
        name        = "GEMINI_API_KEY"
        secret_name = "gemini-api-key"
      }
      env {
        name        = "JWT_SECRET"
        secret_name = "jwt-secret"
      }
      env {
        name        = "ITINERARY_VIEWER_PASSPHRASE"
        secret_name = "viewer-passphrase"
      }
      env {
        name        = "CRON_SECRET"
        secret_name = "cron-secret"
      }
      env {
        name        = "GOOGLE_MAPS_API_KEY"
        secret_name = "google-maps-api-key"
      }
      dynamic "env" {
        for_each = var.vapid_private_key != "" ? [1] : []
        content {
          name        = "VAPID_PRIVATE_KEY"
          secret_name = "vapid-private-key"
        }
      }
    }
  }

  lifecycle {
    ignore_changes = [template[0].container[0].image]
  }

  depends_on = [
    azurerm_role_assignment.kv_secrets_user,
  ]
}
