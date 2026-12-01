terraform {
  required_providers {
    azurerm = {
      source  = "hashicorp/azurerm"
      version = "~> 3.0"
    }
    mailgun = {
      source  = "wgebis/mailgun"
      version = "~> 0.8"
    }
    random = {
      source  = "hashicorp/random"
      version = "~> 3.0"
    }
  }
}

provider "azurerm" {
  features {}
}

provider "mailgun" {
  api_key = var.mailgun_api_key
}

# Suffix for storage account name uniqueness
resource "random_string" "suffix" {
  length  = 6
  lower   = true
  upper   = false
  numeric = true
  special = false
}

locals {
  storage_name = "stitinerary${random_string.suffix.result}"
  tags = {
    project     = var.project
    environment = var.environment
    managed_by  = "terraform"
  }
}

# 1. Look up the pre-existing Portfolio Resources
data "azurerm_resource_group" "portfolio" {
  name = var.resource_group_name
}

data "azurerm_container_app_environment" "portfolio_env" {
  name                = var.container_env_name
  resource_group_name = data.azurerm_resource_group.portfolio.name
}

# 2. Create isolated resource group for Itinerary App configuration/storage
resource "azurerm_resource_group" "itinerary" {
  name     = "rg-${var.project}-${var.environment}"
  location = var.location
  tags     = local.tags
}

# 3. Create Storage Account for Table Storage
resource "azurerm_storage_account" "storage" {
  name                     = local.storage_name
  resource_group_name      = azurerm_resource_group.itinerary.name
  location                 = azurerm_resource_group.itinerary.location
  account_tier             = "Standard"
  account_replication_type = "LRS"
  tags                     = local.tags
}

# 4. Create Tables
resource "azurerm_storage_table" "events" {
  name                 = "ItineraryEvents"
  storage_account_name = azurerm_storage_account.storage.name
}

resource "azurerm_storage_table" "whitelist" {
  name                 = "ItineraryWhitelist"
  storage_account_name = azurerm_storage_account.storage.name
}

# 5. Seed whitelisted emails into the table
# RowKey is Base64 encoded email address (standard no padding)
# zernst3@gmail.com -> emVybnN0M0BnbWFpbC5jb20
# zernst3@live.com  -> emVybnN0M0BsaXZlLmNvbQ
resource "azurerm_storage_table_entity" "admin_seed" {
  storage_account_name = azurerm_storage_account.storage.name
  table_name           = azurerm_storage_table.whitelist.name
  partition_key        = "whitelist"
  row_key              = "emVybnN0M0BnbWFpbC5jb20"

  entity = {
    role = "admin"
  }
}

resource "azurerm_storage_table_entity" "viewer_seed" {
  storage_account_name = azurerm_storage_account.storage.name
  table_name           = azurerm_storage_table.whitelist.name
  partition_key        = "whitelist"
  row_key              = "emVybnN0M0BsaXZlLmNvbQ"

  entity = {
    role = "viewer"
  }
}

# 6. Deploy Container App into existing Environment
resource "azurerm_container_app" "itinerary_app" {
  name                         = "ca-${var.project}-${var.environment}"
  container_app_environment_id = data.azurerm_container_app_environment.portfolio_env.id
  resource_group_name          = azurerm_resource_group.itinerary.name
  revision_mode                = "Single"
  tags                         = local.tags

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
    min_replicas = 0 # Scale down to 0 when idle to save billing
    max_replicas = 1

    container {
      name   = "itinerary-app"
      image  = var.container_image
      cpu    = "0.25"
      memory = "0.5Gi"

      env {
        name  = "PORT"
        value = "8080"
      }
      env {
        name  = "LOCAL_DEV"
        value = "false"
      }
      env {
        name  = "AZURE_STORAGE_ACCOUNT"
        value = azurerm_storage_account.storage.name
      }
      env {
        name  = "AZURE_STORAGE_KEY"
        value = azurerm_storage_account.storage.primary_access_key
      }
      env {
        name  = "MAILGUN_DOMAIN"
        value = var.mailgun_domain
      }
      env {
        name  = "MAILGUN_API_KEY"
        value = var.mailgun_api_key
      }
      env {
        name  = "OPENROUTER_API_KEY"
        value = var.openrouter_api_key
      }
    }
  }
}

# 7. Setup Mailgun Webhook Route to forward emails
resource "mailgun_route" "inbound_email" {
  priority    = 1
  description = "Forward itinerary emails to the Container App webhook"
  expression  = "match_recipient('trips@${var.mailgun_domain}')"
  actions     = [
    "forward('https://${azurerm_container_app.itinerary_app.ingress[0].fqdn}/api/ingest')",
    "stop()"
  ]
}
