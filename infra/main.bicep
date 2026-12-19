targetScope = 'resourceGroup'

@description('Prefix for resource names (lowercase letters/digits).')
@minLength(3)
@maxLength(12)
param prefix string = 'santawatch'
param location string = resourceGroup().location

@description('Container image to run. Leave empty to only provision shared resources (ACR, DB, storage).')
param image string = ''

@secure()
@description('Postgres admin password (URL-safe characters only, it is embedded in a connection URL).')
param pgAdminPassword string

@secure()
@description('Bearer token the Android app uses to talk to the cloud service.')
param appToken string

param sasExpiry string = dateTimeAdd(utcNow(), 'P365D')

var unique = uniqueString(resourceGroup().id, prefix)
var acrName = '${prefix}${unique}'
var storageName = take('${prefix}${unique}', 24)
var pgName = '${prefix}-${unique}-pg'
var pgAdmin = 'santaadmin'
var appName = 'santawatch'

resource logs 'Microsoft.OperationalInsights/workspaces@2023-09-01' = {
  name: '${prefix}-logs'
  location: location
  properties: { sku: { name: 'PerGB2018' }, retentionInDays: 30 }
}

resource acr 'Microsoft.ContainerRegistry/registries@2023-07-01' = {
  name: acrName
  location: location
  sku: { name: 'Basic' }
  properties: { adminUserEnabled: true }
}

resource storage 'Microsoft.Storage/storageAccounts@2023-05-01' = {
  name: storageName
  location: location
  sku: { name: 'Standard_LRS' }
  kind: 'StorageV2'
  properties: { allowBlobPublicAccess: false, minimumTlsVersion: 'TLS1_2', supportsHttpsTrafficOnly: true }
}

resource blobService 'Microsoft.Storage/storageAccounts/blobServices@2023-05-01' = {
  parent: storage
  name: 'default'
}

resource clips 'Microsoft.Storage/storageAccounts/blobServices/containers@2023-05-01' = {
  parent: blobService
  name: 'clips'
}

resource pg 'Microsoft.DBforPostgreSQL/flexibleServers@2023-12-01-preview' = {
  name: pgName
  location: location
  sku: { name: 'Standard_B1ms', tier: 'Burstable' }
  properties: {
    version: '16'
    administratorLogin: pgAdmin
    administratorLoginPassword: pgAdminPassword
    storage: { storageSizeGB: 32 }
    backup: { backupRetentionDays: 7 }
  }
}

resource pgDb 'Microsoft.DBforPostgreSQL/flexibleServers/databases@2023-12-01-preview' = {
  parent: pg
  name: 'santa'
}

// Allows connections from Azure services (including Container Apps).
resource pgAzure 'Microsoft.DBforPostgreSQL/flexibleServers/firewallRules@2023-12-01-preview' = {
  parent: pg
  name: 'AllowAzureServices'
  properties: { startIpAddress: '0.0.0.0', endIpAddress: '0.0.0.0' }
}

resource env 'Microsoft.App/managedEnvironments@2024-03-01' = {
  name: '${prefix}-env'
  location: location
  properties: {
    appLogsConfiguration: {
      destination: 'log-analytics'
      logAnalyticsConfiguration: {
        customerId: logs.properties.customerId
        sharedKey: logs.listKeys().primarySharedKey
      }
    }
  }
}

var clipsSas = storage.listServiceSAS(storage.apiVersion, {
  canonicalizedResource: '/blob/${storage.name}/clips'
  signedResource: 'c'
  signedProtocol: 'https'
  signedPermission: 'rwdl'
  signedExpiry: sasExpiry
}).serviceSasToken

resource app 'Microsoft.App/containerApps@2024-03-01' = if (!empty(image)) {
  name: appName
  location: location
  properties: {
    managedEnvironmentId: env.id
    configuration: {
      // Azure supplies the certificate for the generated Container Apps hostname.
      ingress: { external: true, targetPort: 8080, transport: 'auto', allowInsecure: false }
      registries: [{ server: acr.properties.loginServer, username: acr.listCredentials().username, passwordSecretRef: 'acr-password' }]
      secrets: [
        { name: 'acr-password', value: acr.listCredentials().passwords[0].value }
        { name: 'app-token', value: appToken }
        { name: 'database-url', value: 'postgres://${pgAdmin}:${pgAdminPassword}@${pg.properties.fullyQualifiedDomainName}/santa?sslmode=require' }
        { name: 'blob-url', value: '${storage.properties.primaryEndpoints.blob}clips?${clipsSas}' }
      ]
    }
    template: {
      containers: [
        {
          name: 'cloud'
          image: image
          resources: { cpu: json('0.5'), memory: '1Gi' }
          env: [
            { name: 'APP_TOKEN', secretRef: 'app-token' }
            { name: 'DATABASE_URL', secretRef: 'database-url' }
            { name: 'AZURE_BLOB_CONTAINER_URL', secretRef: 'blob-url' }
            { name: 'RUST_LOG', value: 'info' }
          ]
          probes: [{ type: 'Liveness', httpGet: { path: '/healthz', port: 8080 } }]
        }
      ]
      // The WebSocket hub lives in process memory, so run exactly one replica.
      scale: { minReplicas: 1, maxReplicas: 1 }
    }
  }
  dependsOn: [clips, pgDb, pgAzure]
}

output acrName string = acr.name
output acrLoginServer string = acr.properties.loginServer
output appUrl string = empty(image) ? '' : 'https://${app.properties.configuration.ingress.fqdn}'
