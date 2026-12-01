variable "project" {
  type        = string
  default     = "itinerary-app"
  description = "Project name suffix for resources"
}

variable "environment" {
  type        = string
  default     = "prod"
  description = "Deployment environment"
}

variable "location" {
  type        = string
  default     = "eastus"
  description = "Azure region for new resources"
}

variable "resource_group_name" {
  type        = string
  default     = "MyPortfolioSite"
  description = "The existing resource group containing the Container App Environment"
}

variable "container_env_name" {
  type        = string
  default     = "cae-rust-portfolio-prod"
  description = "The name of the existing Container App Environment"
}

variable "mailgun_api_key" {
  type        = string
  sensitive   = true
  description = "Mailgun secret API key for signature checking and sending OTPs"
}

variable "mailgun_domain" {
  type        = string
  default     = "mg.zachary-ernst.dev"
  description = "Mailgun domain for inbound/outbound emails"
}

variable "openrouter_api_key" {
  type        = string
  sensitive   = true
  description = "API key for OpenRouter (DeepSeek Flash parsing)"
}

variable "container_image" {
  type        = string
  default     = "ghcr.io/zernst3/itinerary-app:latest"
  description = "The itinerary app container image"
}

variable "admin_email" {
  type        = string
  default     = "zernst3@gmail.com"
  description = "Initial whitelisted admin email"
}

variable "viewer_email" {
  type        = string
  default     = "zernst3@live.com"
  description = "Initial whitelisted viewer email"
}
