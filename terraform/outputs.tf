output "app_url" {
  value       = "https://${azurerm_container_app.itinerary_app.ingress[0].fqdn}"
  description = "The public URL of the itinerary application"
}

output "storage_account_name" {
  value       = azurerm_storage_account.storage.name
  description = "The name of the deployed Azure storage account"
}

output "mailgun_route_id" {
  value       = mailgun_route.inbound_email.id
  description = "The Mailgun route ID for email ingestion"
}
