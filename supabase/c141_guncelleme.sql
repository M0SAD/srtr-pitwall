-- c141: Bozuk Türkçe karakterli iRacing adlarını onarır ("Yunus ÅimÅek" → "Yunus Şimşek").
-- Uygulama iRacing'in metnini bazı durumlarda yanlış kod sayfasıyla okuyordu (1.0.459'da düzeltildi); o sırada
-- profillere yazılmış adlar burada düzeltilir. Yalnızca gerçekten bozuk (Latin-1 sanılmış UTF-8) metinler değişir.
-- Sıra: c140'tan sonra. Tekrar çalıştırmak güvenlidir.

create or replace function public.fix_mojibake(p text) returns text
language plpgsql immutable as $$
declare
  r text;
begin
  if p is null or p !~ '[ÃÄÅÆÐÑØ]' then
    return p;
  end if;
  begin
    r := convert_from(convert_to(p, 'LATIN1'), 'UTF8');
  exception when others then
    return p;
  end;
  return r;
end $$;

update public.profiles set iracing_name = public.fix_mojibake(iracing_name)
  where iracing_name is not null and public.fix_mojibake(iracing_name) is distinct from iracing_name;

notify pgrst, 'reload schema';
