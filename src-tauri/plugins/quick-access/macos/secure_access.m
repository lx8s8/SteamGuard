// 原生钥匙串访问。生物认证约束由 securityd 直接施加在存储条目本身，
// 绝不依赖应用内存中的独立布尔标记；免密码预览槽位采用非交互登录钥匙串访问，
// 避免 ad-hoc 签名更新后因 CDHash 变化反复弹出系统钥匙串密码框。
#import <Foundation/Foundation.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <Security/Security.h>
#import <Security/SecTask.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static pthread_mutex_t legacyKeychainLock = PTHREAD_MUTEX_INITIALIZER;

// 仅在访问传统登录钥匙串（preview 槽位）期间加锁临时禁止系统 UI 弹窗，
// 完成后恢复原状，不影响 Data Protection Keychain 的 Touch ID 认证流程。
static OSStatus runWithoutKeychainUI(OSStatus (^operation)(void)) {
    pthread_mutex_lock(&legacyKeychainLock);
    Boolean previous = true;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    OSStatus getStatus = SecKeychainGetUserInteractionAllowed(&previous);
    SecKeychainSetUserInteractionAllowed(false);
    OSStatus status = operation();
    SecKeychainSetUserInteractionAllowed(getStatus == errSecSuccess ? previous : true);
#pragma clang diagnostic pop
    pthread_mutex_unlock(&legacyKeychainLock);
    return status;
}

// 使用条目引用删除旧版 ad-hoc 签名创建的传统登录钥匙串条目。
// 跨签名直接调用 SecItemDelete 可能返回 errSecInvalidOwnerEdit (-25244)，
// 通过 kSecReturnRef 取出引用并调用 SecKeychainItemDelete 可在不读取密文、
// 不触发系统弹窗的前提下完成清理。
static OSStatus deleteLegacyItemsWithoutUI(NSDictionary *query) {
    return runWithoutKeychainUI(^OSStatus(void) {
        OSStatus status = SecItemDelete((__bridge CFDictionaryRef)query);
        if (status == errSecSuccess || status == errSecItemNotFound) {
            return errSecSuccess;
        }
        NSMutableDictionary *refQuery = [query mutableCopy];
        refQuery[(__bridge id)kSecReturnRef] = @YES;
        refQuery[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitAll;
        CFTypeRef matches = NULL;
        OSStatus findStatus = SecItemCopyMatching((__bridge CFDictionaryRef)refQuery, &matches);
        if (findStatus == errSecItemNotFound) {
            return errSecSuccess;
        }
        if (findStatus != errSecSuccess || !matches) {
            if (matches) CFRelease(matches);
            return status;
        }
        OSStatus deleteStatus = errSecSuccess;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        if (CFGetTypeID(matches) == CFArrayGetTypeID()) {
            CFArrayRef items = (CFArrayRef)matches;
            CFIndex count = CFArrayGetCount(items);
            for (CFIndex i = 0; i < count; i++) {
                SecKeychainItemRef item = (SecKeychainItemRef)CFArrayGetValueAtIndex(items, i);
                OSStatus itemStatus = SecKeychainItemDelete(item);
                if (itemStatus != errSecSuccess && itemStatus != errSecItemNotFound) {
                    deleteStatus = itemStatus;
                }
            }
        } else if (CFGetTypeID(matches) == SecKeychainItemGetTypeID()) {
            OSStatus itemStatus = SecKeychainItemDelete((SecKeychainItemRef)matches);
            if (itemStatus != errSecSuccess && itemStatus != errSecItemNotFound) {
                deleteStatus = itemStatus;
            }
        } else {
            deleteStatus = status;
        }
#pragma clang diagnostic pop
        CFRelease(matches);
        return deleteStatus;
    });
}

static BOOL hasDataProtectionIdentity(void) {
    SecTaskRef task = SecTaskCreateFromSelf(kCFAllocatorDefault);
    if (!task) return NO;
    CFTypeRef appID = SecTaskCopyValueForEntitlement(task, CFSTR("com.apple.application-identifier"), NULL);
    CFTypeRef groups = SecTaskCopyValueForEntitlement(task, CFSTR("keychain-access-groups"), NULL);
    BOOL valid = (appID && CFGetTypeID(appID) == CFStringGetTypeID() && CFStringGetLength(appID) > 0)
        || (groups && CFGetTypeID(groups) == CFArrayGetTypeID() && CFArrayGetCount(groups) > 0);
    if (appID) CFRelease(appID);
    if (groups) CFRelease(groups);
    CFRelease(task);
    return valid;
}

// Bits: preview is available, enrolled biometry is available, signing identity
// can use Data Protection Keychain. Checking these never opens a prompt/item.
int32_t steamguard_mac_access_capabilities(void) {
    @autoreleasepool {
        LAContext *context = [[LAContext alloc] init];
        BOOL available = [context canEvaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics error:nil];
        [context invalidate];
        return 1 | (available ? 2 : 0) | (hasDataProtectionIdentity() ? 4 : 0);
    }
}

static NSMutableDictionary *baseQuery(const char *nameSpace, const char *slot) {
    if (!nameSpace || !slot) return nil;
    NSString *identifier = [NSString stringWithUTF8String:nameSpace];
    NSString *account = [NSString stringWithUTF8String:slot];
    if (!identifier || identifier.length == 0 || identifier.length > 200
        || !([account isEqualToString:@"preview"] || [account isEqualToString:@"biometric"])) return nil;
    NSMutableDictionary *query = [@{
        (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: [identifier stringByAppendingString:@".quick-access.v1"],
        (__bridge id)kSecAttrAccount: account,
    } mutableCopy];
    if ([account isEqualToString:@"biometric"]) {
        query[(__bridge id)kSecUseDataProtectionKeychain] = @YES;
    }
    // Preview intentionally uses login Keychain, with the current application
    // ACL. Do not add accessibility/synchronizable attributes: those switch
    // classic macOS items into the provisioning-dependent Keychain backend.
    return query;
}

int32_t steamguard_mac_access_write(const char *nameSpace, const char *slot,
                                   const uint8_t *bytes, size_t length) {
    @autoreleasepool {
        NSMutableDictionary *query = baseQuery(nameSpace, slot);
        if (!query || !bytes || length == 0 || length > 16384) return errSecParam;
        BOOL biometric = strcmp(slot, "biometric") == 0;
        if (biometric) {
            if (!hasDataProtectionIdentity()) return errSecMissingEntitlement;
            LAContext *context = [[LAContext alloc] init];
            BOOL available = [context canEvaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics error:nil];
            [context invalidate];
            if (!available) return errSecNotAvailable;
            SecAccessControlRef control = SecAccessControlCreateWithFlags(kCFAllocatorDefault,
                kSecAttrAccessibleWhenUnlockedThisDeviceOnly, kSecAccessControlBiometryCurrentSet, NULL);
            if (!control) return errSecNotAvailable;
            query[(__bridge id)kSecAttrAccessControl] = (__bridge id)control;
            CFRelease(control);
            query[(__bridge id)kSecAttrSynchronizable] = @NO;
        }
        // Rust 侧会先删除旧条目。拒绝隐式覆盖，确保不会削弱既有的访问控制对象。
        NSData *value = [NSData dataWithBytesNoCopy:(void *)bytes length:length freeWhenDone:NO];
        query[(__bridge id)kSecValueData] = value;
        if (biometric) {
            return SecItemAdd((__bridge CFDictionaryRef)query, NULL);
        }
        return runWithoutKeychainUI(^OSStatus(void) {
            return SecItemAdd((__bridge CFDictionaryRef)query, NULL);
        });
    }
}

int32_t steamguard_mac_access_read(const char *nameSpace, const char *slot,
                                  const char *reason, const char *fallback,
                                  uint8_t **output, size_t *length) {
    @autoreleasepool {
        if (!output || !length) return errSecParam;
        *output = NULL;
        *length = 0;
        NSMutableDictionary *query = baseQuery(nameSpace, slot);
        if (!query) return errSecParam;
        BOOL biometric = strcmp(slot, "biometric") == 0;
        query[(__bridge id)kSecReturnData] = @YES;
        query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
        __block CFTypeRef value = NULL;
        OSStatus status = errSecParam;
        if (biometric) {
            LAContext *context = [[LAContext alloc] init];
            context.touchIDAuthenticationAllowableReuseDuration = 0;
            context.localizedReason = reason ? [NSString stringWithUTF8String:reason] : @"Unlock SteamGuard";
            context.localizedFallbackTitle = fallback ? [NSString stringWithUTF8String:fallback] : @"";
            // 每次读取生物认证条目均使用全新 LAContext，确保单次解锁不会被后续读取复用。
            query[(__bridge id)kSecUseAuthenticationContext] = context;
            status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &value);
            [context invalidate];
        } else {
            // 预览槽位使用传统登录钥匙串，不附加 LAContext 且禁用系统交互弹窗，
            // 避免 ad-hoc 更新后反复弹出登录钥匙串密码框。
            status = runWithoutKeychainUI(^OSStatus(void) {
                return SecItemCopyMatching((__bridge CFDictionaryRef)query, &value);
            });
        }
        if (status != errSecSuccess || !value) {
            if (value) CFRelease(value);
            return status == errSecSuccess ? errSecDecode : status;
        }
        if (CFGetTypeID(value) != CFDataGetTypeID()) {
            CFRelease(value);
            return errSecDecode;
        }
        CFDataRef data = (CFDataRef)value;
        CFIndex count = CFDataGetLength(data);
        if (count <= 0 || count > 16384) {
            CFRelease(value);
            return errSecDecode;
        }
        uint8_t *copy = malloc((size_t)count);
        if (!copy) { CFRelease(value); return errSecAllocate; }
        memcpy(copy, CFDataGetBytePtr(data), (size_t)count);
        *output = copy;
        *length = (size_t)count;
        CFRelease(value);
        return errSecSuccess;
    }
}

int32_t steamguard_mac_access_remove(const char *nameSpace, const char *slot) {
    @autoreleasepool {
        NSMutableDictionary *query = baseQuery(nameSpace, slot);
        if (!query) return errSecParam;
        if (strcmp(slot, "biometric") != 0) {
            return deleteLegacyItemsWithoutUI(query);
        }
        OSStatus status = SecItemDelete((__bridge CFDictionaryRef)query);
        return status == errSecItemNotFound ? errSecSuccess : status;
    }
}

void steamguard_mac_access_free(uint8_t *bytes, size_t length) {
    if (bytes) {
        // Volatile writes prevent dead-store elimination before free().
        volatile uint8_t *p = bytes;
        for (size_t i = 0; i < length; i++) p[i] = 0;
        free(bytes);
    }
}
