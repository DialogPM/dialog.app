// Country calling codes for the phone field, and turning what was typed into an E.164 number.

import 'package:flutter/foundation.dart';

@immutable
class PhoneCountry {
  const PhoneCountry(this.iso, this.dial, this.name, [this.native]);

  /// ISO 3166 code ("RO").
  final String iso;

  /// Calling code without "+" ("40").
  final String dial;

  /// In English.
  final String name;

  /// In the country's own language, when it differs.
  final String? native;

  String get label => native ?? name;

  /// Found by its code, its calling code or its name in either language.
  bool matches(String query) {
    final q = query.trim().toLowerCase();
    if (q.isEmpty) return true;
    final digits = q.startsWith('+') ? q.substring(1) : q;
    if (digits.isNotEmpty && RegExp(r'^\d+$').hasMatch(digits)) return dial.startsWith(digits);
    return iso.toLowerCase() == q || name.toLowerCase().contains(q) || (native?.toLowerCase().contains(q) ?? false);
  }
}

const List<PhoneCountry> kPhoneCountries = [
  PhoneCountry('AF', '93', 'Afghanistan', 'افغانستان'),
  PhoneCountry('AX', '358', 'Åland Islands', 'Åland'),
  PhoneCountry('AL', '355', 'Albania', 'Shqipëria'),
  PhoneCountry('DZ', '213', 'Algeria', 'الجزائر'),
  PhoneCountry('AS', '1684', 'American Samoa'),
  PhoneCountry('AD', '376', 'Andorra'),
  PhoneCountry('AO', '244', 'Angola'),
  PhoneCountry('AI', '1264', 'Anguilla'),
  PhoneCountry('AG', '1268', 'Antigua and Barbuda'),
  PhoneCountry('AR', '54', 'Argentina'),
  PhoneCountry('AM', '374', 'Armenia', 'Հայաստան'),
  PhoneCountry('AW', '297', 'Aruba'),
  PhoneCountry('AU', '61', 'Australia'),
  PhoneCountry('AT', '43', 'Austria', 'Österreich'),
  PhoneCountry('AZ', '994', 'Azerbaijan', 'Azərbaycan'),
  PhoneCountry('BS', '1242', 'Bahamas'),
  PhoneCountry('BH', '973', 'Bahrain', 'البحرين'),
  PhoneCountry('BD', '880', 'Bangladesh', 'বাংলাদেশ'),
  PhoneCountry('BB', '1246', 'Barbados'),
  PhoneCountry('BY', '375', 'Belarus', 'Беларусь'),
  PhoneCountry('BE', '32', 'Belgium', 'België / Belgique'),
  PhoneCountry('BZ', '501', 'Belize'),
  PhoneCountry('BJ', '229', 'Benin', 'Bénin'),
  PhoneCountry('BM', '1441', 'Bermuda'),
  PhoneCountry('BT', '975', 'Bhutan'),
  PhoneCountry('BO', '591', 'Bolivia'),
  PhoneCountry('BA', '387', 'Bosnia and Herzegovina', 'Bosna i Hercegovina'),
  PhoneCountry('BW', '267', 'Botswana'),
  PhoneCountry('BR', '55', 'Brazil', 'Brasil'),
  PhoneCountry('IO', '246', 'British Indian Ocean Territory'),
  PhoneCountry('VG', '1284', 'British Virgin Islands'),
  PhoneCountry('BN', '673', 'Brunei'),
  PhoneCountry('BG', '359', 'Bulgaria', 'България'),
  PhoneCountry('BF', '226', 'Burkina Faso'),
  PhoneCountry('BI', '257', 'Burundi'),
  PhoneCountry('KH', '855', 'Cambodia', 'កម្ពុជា'),
  PhoneCountry('CM', '237', 'Cameroon', 'Cameroun'),
  PhoneCountry('CA', '1', 'Canada'),
  PhoneCountry('CV', '238', 'Cape Verde', 'Cabo Verde'),
  PhoneCountry('BQ', '599', 'Caribbean Netherlands', 'Caribisch Nederland'),
  PhoneCountry('KY', '1345', 'Cayman Islands'),
  PhoneCountry('CF', '236', 'Central African Republic', 'République centrafricaine'),
  PhoneCountry('TD', '235', 'Chad', 'Tchad'),
  PhoneCountry('CL', '56', 'Chile'),
  PhoneCountry('CN', '86', 'China', '中国'),
  PhoneCountry('CX', '61', 'Christmas Island'),
  PhoneCountry('CC', '61', 'Cocos Islands'),
  PhoneCountry('CO', '57', 'Colombia'),
  PhoneCountry('KM', '269', 'Comoros', 'Comores'),
  PhoneCountry('CG', '242', 'Congo (Brazzaville)'),
  PhoneCountry('CD', '243', 'Congo (Kinshasa)'),
  PhoneCountry('CK', '682', 'Cook Islands'),
  PhoneCountry('CR', '506', 'Costa Rica'),
  PhoneCountry('HR', '385', 'Croatia', 'Hrvatska'),
  PhoneCountry('CU', '53', 'Cuba'),
  PhoneCountry('CW', '599', 'Curaçao'),
  PhoneCountry('CY', '357', 'Cyprus', 'Κύπρος'),
  PhoneCountry('CZ', '420', 'Czechia', 'Česko'),
  PhoneCountry('DK', '45', 'Denmark', 'Danmark'),
  PhoneCountry('DJ', '253', 'Djibouti'),
  PhoneCountry('DM', '1767', 'Dominica'),
  PhoneCountry('DO', '1809', 'Dominican Republic', 'República Dominicana'),
  PhoneCountry('EC', '593', 'Ecuador'),
  PhoneCountry('EG', '20', 'Egypt', 'مصر'),
  PhoneCountry('SV', '503', 'El Salvador'),
  PhoneCountry('GQ', '240', 'Equatorial Guinea', 'Guinea Ecuatorial'),
  PhoneCountry('ER', '291', 'Eritrea'),
  PhoneCountry('EE', '372', 'Estonia', 'Eesti'),
  PhoneCountry('SZ', '268', 'Eswatini'),
  PhoneCountry('ET', '251', 'Ethiopia', 'ኢትዮጵያ'),
  PhoneCountry('FK', '500', 'Falkland Islands'),
  PhoneCountry('FO', '298', 'Faroe Islands', 'Føroyar'),
  PhoneCountry('FJ', '679', 'Fiji'),
  PhoneCountry('FI', '358', 'Finland', 'Suomi'),
  PhoneCountry('FR', '33', 'France'),
  PhoneCountry('GF', '594', 'French Guiana', 'Guyane'),
  PhoneCountry('PF', '689', 'French Polynesia', 'Polynésie française'),
  PhoneCountry('GA', '241', 'Gabon'),
  PhoneCountry('GM', '220', 'Gambia'),
  PhoneCountry('GE', '995', 'Georgia', 'საქართველო'),
  PhoneCountry('DE', '49', 'Germany', 'Deutschland'),
  PhoneCountry('GH', '233', 'Ghana'),
  PhoneCountry('GI', '350', 'Gibraltar'),
  PhoneCountry('GR', '30', 'Greece', 'Ελλάδα'),
  PhoneCountry('GL', '299', 'Greenland', 'Kalaallit Nunaat'),
  PhoneCountry('GD', '1473', 'Grenada'),
  PhoneCountry('GP', '590', 'Guadeloupe'),
  PhoneCountry('GU', '1671', 'Guam'),
  PhoneCountry('GT', '502', 'Guatemala'),
  PhoneCountry('GG', '44', 'Guernsey'),
  PhoneCountry('GN', '224', 'Guinea', 'Guinée'),
  PhoneCountry('GW', '245', 'Guinea-Bissau', 'Guiné-Bissau'),
  PhoneCountry('GY', '592', 'Guyana'),
  PhoneCountry('HT', '509', 'Haiti', 'Haïti'),
  PhoneCountry('HN', '504', 'Honduras'),
  PhoneCountry('HK', '852', 'Hong Kong', '香港'),
  PhoneCountry('HU', '36', 'Hungary', 'Magyarország'),
  PhoneCountry('IS', '354', 'Iceland', 'Ísland'),
  PhoneCountry('IN', '91', 'India', 'भारत'),
  PhoneCountry('ID', '62', 'Indonesia'),
  PhoneCountry('IR', '98', 'Iran', 'ایران'),
  PhoneCountry('IQ', '964', 'Iraq', 'العراق'),
  PhoneCountry('IE', '353', 'Ireland'),
  PhoneCountry('IM', '44', 'Isle of Man'),
  PhoneCountry('IL', '972', 'Israel', 'ישראל'),
  PhoneCountry('IT', '39', 'Italy', 'Italia'),
  PhoneCountry('CI', '225', 'Ivory Coast', 'Côte d’Ivoire'),
  PhoneCountry('JM', '1876', 'Jamaica'),
  PhoneCountry('JP', '81', 'Japan', '日本'),
  PhoneCountry('JE', '44', 'Jersey'),
  PhoneCountry('JO', '962', 'Jordan', 'الأردن'),
  PhoneCountry('KZ', '7', 'Kazakhstan', 'Қазақстан'),
  PhoneCountry('KE', '254', 'Kenya'),
  PhoneCountry('KI', '686', 'Kiribati'),
  PhoneCountry('XK', '383', 'Kosovo', 'Kosova'),
  PhoneCountry('KW', '965', 'Kuwait', 'الكويت'),
  PhoneCountry('KG', '996', 'Kyrgyzstan', 'Кыргызстан'),
  PhoneCountry('LA', '856', 'Laos', 'ລາວ'),
  PhoneCountry('LV', '371', 'Latvia', 'Latvija'),
  PhoneCountry('LB', '961', 'Lebanon', 'لبنان'),
  PhoneCountry('LS', '266', 'Lesotho'),
  PhoneCountry('LR', '231', 'Liberia'),
  PhoneCountry('LY', '218', 'Libya', 'ليبيا'),
  PhoneCountry('LI', '423', 'Liechtenstein'),
  PhoneCountry('LT', '370', 'Lithuania', 'Lietuva'),
  PhoneCountry('LU', '352', 'Luxembourg'),
  PhoneCountry('MO', '853', 'Macao', '澳門'),
  PhoneCountry('MG', '261', 'Madagascar'),
  PhoneCountry('MW', '265', 'Malawi'),
  PhoneCountry('MY', '60', 'Malaysia'),
  PhoneCountry('MV', '960', 'Maldives'),
  PhoneCountry('ML', '223', 'Mali'),
  PhoneCountry('MT', '356', 'Malta'),
  PhoneCountry('MH', '692', 'Marshall Islands'),
  PhoneCountry('MQ', '596', 'Martinique'),
  PhoneCountry('MR', '222', 'Mauritania', 'موريتانيا'),
  PhoneCountry('MU', '230', 'Mauritius'),
  PhoneCountry('YT', '262', 'Mayotte'),
  PhoneCountry('MX', '52', 'Mexico', 'México'),
  PhoneCountry('FM', '691', 'Micronesia'),
  PhoneCountry('MD', '373', 'Moldova'),
  PhoneCountry('MC', '377', 'Monaco'),
  PhoneCountry('MN', '976', 'Mongolia', 'Монгол'),
  PhoneCountry('ME', '382', 'Montenegro', 'Crna Gora'),
  PhoneCountry('MS', '1664', 'Montserrat'),
  PhoneCountry('MA', '212', 'Morocco', 'المغرب'),
  PhoneCountry('MZ', '258', 'Mozambique', 'Moçambique'),
  PhoneCountry('MM', '95', 'Myanmar', 'မြန်မာ'),
  PhoneCountry('NA', '264', 'Namibia'),
  PhoneCountry('NR', '674', 'Nauru'),
  PhoneCountry('NP', '977', 'Nepal', 'नेपाल'),
  PhoneCountry('NL', '31', 'Netherlands', 'Nederland'),
  PhoneCountry('NC', '687', 'New Caledonia', 'Nouvelle-Calédonie'),
  PhoneCountry('NZ', '64', 'New Zealand'),
  PhoneCountry('NI', '505', 'Nicaragua'),
  PhoneCountry('NE', '227', 'Niger'),
  PhoneCountry('NG', '234', 'Nigeria'),
  PhoneCountry('NU', '683', 'Niue'),
  PhoneCountry('NF', '672', 'Norfolk Island'),
  PhoneCountry('KP', '850', 'North Korea', '조선'),
  PhoneCountry('MK', '389', 'North Macedonia', 'Северна Македонија'),
  PhoneCountry('MP', '1670', 'Northern Mariana Islands'),
  PhoneCountry('NO', '47', 'Norway', 'Norge'),
  PhoneCountry('OM', '968', 'Oman', 'عُمان'),
  PhoneCountry('PK', '92', 'Pakistan', 'پاکستان'),
  PhoneCountry('PW', '680', 'Palau'),
  PhoneCountry('PS', '970', 'Palestine', 'فلسطين'),
  PhoneCountry('PA', '507', 'Panama', 'Panamá'),
  PhoneCountry('PG', '675', 'Papua New Guinea'),
  PhoneCountry('PY', '595', 'Paraguay'),
  PhoneCountry('PE', '51', 'Peru', 'Perú'),
  PhoneCountry('PH', '63', 'Philippines', 'Pilipinas'),
  PhoneCountry('PL', '48', 'Poland', 'Polska'),
  PhoneCountry('PT', '351', 'Portugal'),
  PhoneCountry('PR', '1787', 'Puerto Rico'),
  PhoneCountry('QA', '974', 'Qatar', 'قطر'),
  PhoneCountry('RO', '40', 'Romania', 'România'),
  PhoneCountry('RU', '7', 'Russia', 'Россия'),
  PhoneCountry('RW', '250', 'Rwanda'),
  PhoneCountry('RE', '262', 'Réunion'),
  PhoneCountry('BL', '590', 'Saint Barthélemy'),
  PhoneCountry('SH', '290', 'Saint Helena'),
  PhoneCountry('KN', '1869', 'Saint Kitts and Nevis'),
  PhoneCountry('LC', '1758', 'Saint Lucia'),
  PhoneCountry('MF', '590', 'Saint Martin'),
  PhoneCountry('PM', '508', 'Saint Pierre and Miquelon'),
  PhoneCountry('VC', '1784', 'Saint Vincent and the Grenadines'),
  PhoneCountry('WS', '685', 'Samoa'),
  PhoneCountry('SM', '378', 'San Marino'),
  PhoneCountry('SA', '966', 'Saudi Arabia', 'السعودية'),
  PhoneCountry('SN', '221', 'Senegal', 'Sénégal'),
  PhoneCountry('RS', '381', 'Serbia', 'Srbija'),
  PhoneCountry('SC', '248', 'Seychelles'),
  PhoneCountry('SL', '232', 'Sierra Leone'),
  PhoneCountry('SG', '65', 'Singapore'),
  PhoneCountry('SX', '1721', 'Sint Maarten'),
  PhoneCountry('SK', '421', 'Slovakia', 'Slovensko'),
  PhoneCountry('SI', '386', 'Slovenia', 'Slovenija'),
  PhoneCountry('SB', '677', 'Solomon Islands'),
  PhoneCountry('SO', '252', 'Somalia', 'Soomaaliya'),
  PhoneCountry('ZA', '27', 'South Africa'),
  PhoneCountry('KR', '82', 'South Korea', '대한민국'),
  PhoneCountry('SS', '211', 'South Sudan'),
  PhoneCountry('ES', '34', 'Spain', 'España'),
  PhoneCountry('LK', '94', 'Sri Lanka', 'ශ්‍රී ලංකාව'),
  PhoneCountry('SD', '249', 'Sudan', 'السودان'),
  PhoneCountry('SR', '597', 'Suriname'),
  PhoneCountry('SJ', '47', 'Svalbard and Jan Mayen'),
  PhoneCountry('SE', '46', 'Sweden', 'Sverige'),
  PhoneCountry('CH', '41', 'Switzerland', 'Schweiz / Suisse / Svizzera'),
  PhoneCountry('SY', '963', 'Syria', 'سوريا'),
  PhoneCountry('ST', '239', 'São Tomé and Príncipe'),
  PhoneCountry('TW', '886', 'Taiwan', '台灣'),
  PhoneCountry('TJ', '992', 'Tajikistan', 'Тоҷикистон'),
  PhoneCountry('TZ', '255', 'Tanzania'),
  PhoneCountry('TH', '66', 'Thailand', 'ไทย'),
  PhoneCountry('TL', '670', 'Timor-Leste'),
  PhoneCountry('TG', '228', 'Togo'),
  PhoneCountry('TK', '690', 'Tokelau'),
  PhoneCountry('TO', '676', 'Tonga'),
  PhoneCountry('TT', '1868', 'Trinidad and Tobago'),
  PhoneCountry('TN', '216', 'Tunisia', 'تونس'),
  PhoneCountry('TR', '90', 'Turkey', 'Türkiye'),
  PhoneCountry('TM', '993', 'Turkmenistan', 'Türkmenistan'),
  PhoneCountry('TC', '1649', 'Turks and Caicos Islands'),
  PhoneCountry('TV', '688', 'Tuvalu'),
  PhoneCountry('VI', '1340', 'U.S. Virgin Islands'),
  PhoneCountry('UG', '256', 'Uganda'),
  PhoneCountry('UA', '380', 'Ukraine', 'Україна'),
  PhoneCountry('AE', '971', 'United Arab Emirates', 'الإمارات'),
  PhoneCountry('GB', '44', 'United Kingdom'),
  PhoneCountry('US', '1', 'United States'),
  PhoneCountry('UY', '598', 'Uruguay'),
  PhoneCountry('UZ', '998', 'Uzbekistan', 'Oʻzbekiston'),
  PhoneCountry('VU', '678', 'Vanuatu'),
  PhoneCountry('VA', '39', 'Vatican City', 'Città del Vaticano'),
  PhoneCountry('VE', '58', 'Venezuela'),
  PhoneCountry('VN', '84', 'Vietnam', 'Việt Nam'),
  PhoneCountry('WF', '681', 'Wallis and Futuna'),
  PhoneCountry('YE', '967', 'Yemen', 'اليمن'),
  PhoneCountry('ZM', '260', 'Zambia'),
  PhoneCountry('ZW', '263', 'Zimbabwe'),
];

/// Countries where a leading 0 is part of the number, not the prefix for calls inside the country.
const _keepZero = {'IT', 'SM', 'VA', 'CI', 'CG'};

/// Countries for the languages whose code is not a country's code.
const _byLanguage = {
  'en': 'US', 'uk': 'UA', 'cs': 'CZ', 'el': 'GR', 'sq': 'AL', 'da': 'DK', 'sv': 'SE', 'nb': 'NO', 'ja': 'JP', 'ko': 'KR',
  'zh': 'CN', 'zh-Hant': 'TW', 'vi': 'VN', 'hi': 'IN', 'te': 'IN', 'ta': 'IN', 'bn': 'BD', 'ur': 'PK', 'fa': 'IR', 'ar': 'SA',
  'he': 'IL', 'ms': 'MY', 'sw': 'KE', 'fil': 'PH', 'am': 'ET', 'kk': 'KZ', 'sr-Latn': 'RS', //
};

PhoneCountry? phoneCountry(String? iso) {
  final code = iso?.toUpperCase();
  for (final c in kPhoneCountries) {
    if (c.iso == code) return c;
  }
  return null;
}

/// The country to start with: the phone's region, otherwise the one of the app's language.
PhoneCountry defaultPhoneCountry({String? region, required String lang}) =>
    phoneCountry(region) ?? phoneCountry(_byLanguage[lang] ?? lang) ?? phoneCountry('US')!;

/// The E.164 form ("+40712345678") of [typed] in [country], or null when it cannot be a number.
/// A number typed with its own "+" or "00" prefix is taken as it is.
String? phoneE164(PhoneCountry country, String typed) {
  final text = typed.trim();
  var digits = text.replaceAll(RegExp(r'\D'), '');
  String full;
  if (text.startsWith('+')) {
    full = digits;
  } else if (digits.startsWith('00')) {
    full = digits.substring(2);
  } else {
    if (digits.startsWith('0') && !_keepZero.contains(country.iso)) digits = digits.substring(1);
    if (digits.length < 4) return null;
    full = '${country.dial}$digits';
  }
  // E.164: at most 15 digits, and no calling code starts with 0.
  return RegExp(r'^[1-9]\d{6,14}$').hasMatch(full) ? '+$full' : null;
}

/// "+40 712 345 678": the calling code apart and the rest in groups of three.
String formatPhone(String e164) {
  final digits = e164.replaceAll(RegExp(r'\D'), '');
  String? dial;
  for (final c in kPhoneCountries) {
    if (digits.startsWith(c.dial) && c.dial.length > (dial?.length ?? 0)) dial = c.dial;
  }
  if (dial == null) return '+$digits';
  final rest = digits.substring(dial.length);
  final groups = <String>[];
  for (var i = 0; i < rest.length;) {
    // A single digit never stands alone at the end.
    final left = rest.length - i;
    final n = left == 4 ? 4 : (left < 3 ? left : 3);
    groups.add(rest.substring(i, i + n));
    i += n;
  }
  return '+$dial ${groups.join(' ')}';
}
