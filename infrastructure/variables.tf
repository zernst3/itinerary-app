variable "project" {
  description = "Short project slug used in resource names."
  type        = string
  default     = "itinerary"
}

variable "environment" {
  description = "Deployment environment slug (prod, staging, ...)."
  type        = string
  default     = "prod"
}

variable "resource_group_name" {
  description = "Self-contained Resource Group for itinerary-app."
  type        = string
  default     = "ItineraryApp"
}

variable "location" {
  description = "Azure region."
  type        = string
  default     = "eastus"
}

variable "container_image" {
  description = "Initial placeholder image; GitHub Actions deploy updates this on push to main."
  type        = string
  default     = "mcr.microsoft.com/azuredocs/containerapps-helloworld:latest"
}

variable "ghcr_username" {
  description = "GitHub username for pulling a PRIVATE ghcr.io image (leave blank if image is public)."
  type        = string
  default     = ""
}

variable "ghcr_token" {
  description = "GitHub PAT with read:packages for a PRIVATE ghcr.io image (pass via TF_VAR_ghcr_token)."
  type        = string
  sensitive   = true
  default     = ""
}

variable "public_app_url" {
  description = "Public custom domain URL (e.g. https://itinerary.zachary-ernst.dev)."
  type        = string
  default     = "https://itinerary.zachary-ernst.dev"
}

variable "admin_emails" {
  description = "Comma-separated verified admin email addresses allowed to log in and forward travel emails."
  type        = string
}

variable "traveler_name" {
  description = "Display name shown on the encrypted family viewer."
  type        = string
  default     = "Zach"
}

variable "mailgun_domain" {
  description = "Verified Mailgun domain (e.g. mg.zachary-ernst.dev)."
  type        = string
  default     = "mg.zachary-ernst.dev"
}

variable "mailgun_api_key_secret_id" {
  description = "Versionless id of mailgun-api-key in the shared vault (shared-infra repo output mailgun_api_key_secret_id). The container always reads its latest version."
  type        = string
  default     = "https://kvsharedupp3t9.vault.azure.net/secrets/mailgun-api-key"
}

variable "mailgun_webhook_signing_key" {
  description = "Mailgun HTTP Webhook Signing Key for /api/ingest (TF_VAR_mailgun_webhook_signing_key). Required: it used to fall back to the API key, which no longer passes through Terraform."
  type        = string
  sensitive   = true

  validation {
    condition     = length(var.mailgun_webhook_signing_key) > 0
    error_message = "Set TF_VAR_mailgun_webhook_signing_key (Mailgun > Sending > Webhooks > HTTP webhook signing key)."
  }
}

variable "gemini_api_key" {
  description = "Gemini Developer API key (TF_VAR_gemini_api_key). Stored in Key Vault."
  type        = string
  sensitive   = true
}

variable "gemini_model" {
  description = "Gemini model ID (evergreen alias by default so model upgrades require zero code edits)."
  type        = string
  default     = "gemini-flash-lite-latest"
}

variable "jwt_secret" {
  description = "Random 32+ char HMAC secret for admin JWTs (TF_VAR_jwt_secret)."
  type        = string
  sensitive   = true
}

variable "viewer_passphrase" {
  description = "Shared passphrase family uses to decrypt the live itinerary (TF_VAR_viewer_passphrase)."
  type        = string
  sensitive   = true
}

variable "cron_secret" {
  description = "Shared secret for GitHub Actions 15-min check-in reminder cron (TF_VAR_cron_secret)."
  type        = string
  sensitive   = true
}

variable "vapid_public_key" {
  description = "Web Push VAPID public key (optional; generate with `npx web-push generate-vapid-keys`)."
  type        = string
  default     = ""
}

variable "vapid_private_key" {
  description = "Web Push VAPID private key (TF_VAR_vapid_private_key)."
  type        = string
  sensitive   = true
  default     = ""
}

variable "vapid_subject" {
  description = "Web Push VAPID contact URI (mailto:...)."
  type        = string
  default     = "mailto:admin@zachary-ernst.dev"
}

variable "cpu" {
  type    = number
  default = 0.25
}

variable "memory" {
  type    = string
  default = "0.5Gi"
}
